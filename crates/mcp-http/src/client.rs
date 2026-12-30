//! The client role. The host calls a method, then takes [`Client::next_action`] until it gives `None`, and performs
//! the actions in their order. [`Client::deadline`] says when to call [`Client::on_time`].
//!
//! No request is ever sent twice. A server that answers with 307 or 308 says that it did not serve the request, so this client
//! sends it once more, to the address that the server names. What is known about a request
//! without an answer is in [`Ran`].
use crate::{
    Era, Millis, SUBSCRIPTION_ID,
    address::{Address, shown},
    auth::{self, Challenge},
    fields::{self, Fields},
    message::{Id, Kind, Message, Unreadable},
    sse::{Decoder, Event, Item},
};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    sync::Arc,
};

/// One HTTP request and its response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExchangeId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Post,
    Get,
    Delete,
}
impl Verb {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Get => "GET",
            Self::Delete => "DELETE",
        }
    }
}

/// A request without its address.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub verb: Verb,
    pub fields: Fields,
    pub body: Option<String>,
}
impl fmt::Debug for Request {
    /// Without the values of its fields, because some are secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = fields::Names(&self.fields);
        f.debug_struct("Request").field("verb", &self.verb).field("fields", &names).field("body", &self.body).finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Send this there and report head, body and end. The host must not follow a redirect, answer a challenge or repeat it. This client
    /// follows redirects itself, each as a new exchange.
    ///
    /// `bare`: a redirect led this message to another origin than that of [`Client::new`], perhaps with a way back. **Nothing that was given
    /// for the first server may go there or decide there:** no client certificate, no trust of its own, no cookies, no password. The
    /// request itself has none of it already.
    Open { exchange: ExchangeId, address: Arc<Address>, request: Request, bare: bool },
    /// Give this exchange up at once, by closing its response. Later reports about it are ignored.
    Close { exchange: ExchangeId },
    /// For the caller.
    Deliver(Delivery),
}

/// The status and header fields of a response.
#[derive(Clone, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    pub fields: Fields,
    /// There may have been more fields, and this host was not told. A browser shows a page only a few fields of a response from
    /// another origin (`response.type` is then `cors`). So a field that is missing here may still have been sent.
    pub partial: bool,
    /// Whether the answer comes from another address, because the host followed a redirect although it was asked not to. `None`: the
    /// host does not know. **An answer is used only for `Some(false)`**. `fetch` tells it as `response.redirected`.
    pub followed: Option<bool>,
}
impl fmt::Debug for Head {
    /// Without the values of its fields. One of them is the id of the session.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = fields::Names(&self.fields);
        let mut shown = f.debug_struct("Head");
        shown.field("status", &self.status).field("fields", &names);
        shown.field("partial", &self.partial).field("followed", &self.followed).finish()
    }
}

/// How an exchange ended other than by the end of its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFailure {
    /// The host is certain that no byte of the request left. Say [`HostFailure::Broken`] in any doubt, as with `fetch`, and also when
    /// only the address of a redirect could not be reached: the request had left before that.
    NotSent,
    /// The connection failed before the response was complete.
    Broken,
    /// There was a redirect whose status and target the host cannot see, as with `fetch` in a browser.
    HiddenRedirect,
}

/// What is known about a request that has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// Nothing was sent.
    No,
    /// The server gave a 2026-07-28 error that is for requests it does not take: `-32020` or `-32022` with 400, `-32601`
    /// with 404, and no redirect came before. No page says that nothing ran first, so "no effect" is the caller's inference.
    Refused,
    /// It may have run. Repeating it can repeat its effects.
    Unknown,
}

/// What an answer to a 2026-07-28 request says about the server. A reading for clients that want one. The MCP kind
/// decides from status and message itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EraSign {
    /// It speaks 2026-07-28 or later. Falling back to `initialize` is not allowed.
    Modern,
    /// It gave no recognized modern error. The client may go on with `initialize`. That is a rule for clients and no
    /// proof: a proxy or a wrong path can answer in the same way.
    Legacy,
    Unclear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NotSent,
    /// The connection or stream ended before the answer, and no resumption is possible or was successful.
    Lost,
    /// The same, and the reason is the host's own limit: the last event had an id longer than [`Config::max_event_id`].
    Unplaced,
    /// No event with data came within the host's limit after the stream broke.
    Silent,
    /// The host's time limit for this request passed. It was cancelled where the revision allows that.
    TimedOut,
    /// The server refused without a JSON-RPC answer. `body` is its text, cut to the limit, for the local host only.
    Status {
        status: u16,
        body: String,
    },
    /// 401, or 403 with a challenge. `raw` has the field values as sent. With a result in the body it is [`Failure::Unreadable`] instead,
    /// because nobody knows then whether the request ran.
    Authorization {
        status: u16,
        challenges: Vec<Challenge>,
        raw: Vec<String>,
        /// There is no challenge here, and there may have been one that this host was not shown.
        unseen: bool,
    },
    /// The server refused this message, and the reason may be that it does not carry `field`. The server may have given its value
    /// in a response of which this host was not shown everything. So nobody can say that the message itself was wrong.
    Unseen {
        field: &'static str,
        status: u16,
        body: String,
    },
    /// A redirect that was not followed. `status` is `None` when the host could not see it.
    Redirect {
        status: Option<u16>,
        /// As the server wrote it, if it wrote exactly one.
        location: Option<Location>,
        why: Unfollowed,
    },
    /// `origin` asks for credentials, in answer to a request without the host's fields, because a redirect led this message to another
    /// origin. They would not be sent there either, so **new credentials would not help**.
    Withheld {
        status: u16,
        origin: String,
        challenges: Vec<Challenge>,
    },
    /// The answer comes from another address (`known`), or the host cannot say that it does not. It was not read. The request may
    /// have had its effect here or there, and whatever it carried, such as a token, may have gone there too.
    Elsewhere {
        known: bool,
    },
    /// 404 to the POST of this request, which named a session (2025-11-25, Session Management).
    SessionGone,
    /// The answer is neither JSON nor an event stream.
    ContentType(String),
    /// The answer breaks the protocol.
    Unreadable(&'static str),
    TooLarge,
    /// The client was closed.
    Closed,
}

/// The text of a `Location`, as the server wrote it.
#[derive(Clone, PartialEq, Eq)]
pub struct Location(pub String);
impl fmt::Debug for Location {
    /// Without the query.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", shown(&self.0))
    }
}

/// Why a redirect was not followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfollowed {
    /// This status does not mean that the same request belongs elsewhere.
    Status,
    /// There is not exactly one `Location`, or it names no address that this host can use.
    Location,
    /// From `https` to `http`.
    Insecure,
    /// More in a row than the host allows.
    TooMany,
    /// The host's own rule. Or it was about the DELETE of a session, and led to an origin that has nothing to do with that session.
    Refused,
    /// The session of this message is gone.
    SessionLost,
    /// The host could not see it.
    Hidden,
    /// The client was closed, or whoever sent the message took it back ([`Client::take_back`]). It would begin anew there.
    Closed,
}

/// One redirect.
#[derive(Clone, Copy)]
pub struct Redirect<'a> {
    pub status: u16,
    pub from: &'a Address,
    /// As the server wrote it.
    pub location: Option<&'a str>,
    /// Where the request goes next if the host agrees. `None`: it will not be followed.
    pub to: Option<&'a Address>,
}
impl fmt::Debug for Redirect<'_> {
    /// Without any query.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut told = f.debug_struct("Redirect");
        told.field("status", &self.status).field("from", self.from);
        told.field("location", &self.location.map(shown)).field("to", &self.to).finish()
    }
}

/// Where a client would go, for a host that has a rule or keeps a record. Either can be somebody else's choice: whoever wrote the
/// source of an OBI, or a server.
#[derive(Clone, Copy, Debug)]
pub enum Visit<'a> {
    /// The address of the client itself. Every message starts there, so this comes once for each client, before anything is opened.
    First(&'a Address),
    /// After an answer, also when it is not followed.
    Redirect(Redirect<'a>),
}
impl<'a> Visit<'a> {
    /// `None`: this redirect is not followed, whatever the host says.
    pub fn to(&self) -> Option<&'a Address> {
        match self {
            Self::First(to) => Some(*to),
            Self::Redirect(redirect) => redirect.to,
        }
    }
}

/// The one rule of a host for every address. `false` refuses it. It sees names, and a name can lead to any machine: only the host that
/// opens the connection knows to which.
#[derive(Clone)]
pub struct Policy(pub Arc<dyn Fn(&Visit<'_>) -> bool + Send + Sync>);
impl fmt::Debug for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Policy")
    }
}

impl Policy {
    /// Every address. The source of an OBI and every server can then have a message sent to anything that this host reaches.
    pub fn any() -> Self {
        Self(Arc::new(|_: &Visit<'_>| true))
    }

    /// No redirect from a public address into the host's own machine or network ([`Address::is_inside`]). The first address may be there,
    /// because a source can mean that. **A public name that leads to such an address passes**, because a policy sees only the name.
    pub fn outside_stays_outside() -> Self {
        Self(Arc::new(|visit: &Visit<'_>| match visit {
            Visit::Redirect(Redirect { from, to: Some(to), .. }) => from.is_inside() || !to.is_inside(),
            _ => true,
        }))
    }
}

/// Who asked what a message answers, or gave the state that it returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asker {
    /// The server at the address of the client.
    Home,
    /// This origin, to which a redirect had led. A name that is no origin stands for none.
    Origin(String),
}

/// An answer that a redirect leads to an origin that is neither the client's own nor the one that asked. What somebody meant for one
/// server would then reach another.
#[derive(Clone, Copy, Debug)]
pub struct Astray<'a> {
    pub from: &'a Address,
    pub to: &'a Address,
    /// The origin that asked, as [`Address::origin`] writes it.
    pub asker: &'a str,
}

/// Whether an answer may go there all the same. It has a type of its own, so that a [`Policy`], which judges addresses, never says yes to
/// this by accident.
#[derive(Clone)]
pub struct Passing(pub Arc<dyn Fn(&Astray<'_>) -> bool + Send + Sync>);
impl fmt::Debug for Passing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Passing")
    }
}

/// The most redirects of one request, whatever a host says.
pub const MOST_REDIRECTS: u32 = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// The answer to a request that was cancelled or never made.
    Late,
    /// 2026-07-28 servers send no requests (2026-07-28, Receiving Messages).
    ServerRequest,
    /// A notification on a listen stream without that subscription's id (2026-07-28, Subscriptions).
    Untagged,
    /// A `notifications/cancelled` for something other than a listen (2026-07-28, Cancellation, MUST NOT).
    Cancelled,
    /// An event with another name.
    EventName(String),
    /// An event that holds no JSON-RPC message.
    Unreadable,
    /// A request that came on a stream of an earlier session, or from another origin than that of the session. An answer would go to
    /// the present one.
    OtherSession,
}

/// What waits for new authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Held {
    /// The GET for the rest of the answer to this request. **The request itself was accepted earlier and may be running, so it must not be
    /// sent again.** The call waits within its time limits.
    Call(Id),
    /// The GET for messages outside a request.
    Listen,
    /// A notification or answer that the caller sent.
    Post(ExchangeId),
    /// An answer that [`crate::driver::Settings::reply`] gave, so the caller has not seen the question.
    Reply(ExchangeId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The JSON-RPC response to a request, whatever the HTTP status was. `ran` is meant for an error. A result says itself
    /// that the server answered, and `isError` in it does not prove that the tool ran. `from` is the address that sent it, which is
    /// another one than the client's after a redirect. `redirected`: a redirect came before it, also within one origin.
    Answer {
        id: Id,
        message: Message,
        status: u16,
        ran: Ran,
        era: Option<EraSign>,
        from: Arc<Address>,
        redirected: bool,
    },
    /// There will be no answer. `redirected`: a redirect came before that, so nothing proves that no server ran it.
    Failed { id: Id, failure: Failure, ran: Ran, era: Option<EraSign>, redirected: bool },
    /// A notification or a server request. `on` is the request on whose stream it came. A server request is answered
    /// with [`Client::send`]. `status` is that of the stream, and `from` its address. `redirected` as for an answer. On a listen stream it can
    /// come before the acknowledgement, which a server must not do. That is for the caller to judge.
    Message { message: Message, on: Option<Id>, status: u16, from: Arc<Address>, redirected: bool },
    /// The server wants new authorization for this, and it waits. [`Client::renew`] sends it again, and [`Client::give_up`] ends it.
    /// `attempt` says how often it was refused since the server took it and a message came on its stream.
    Paused { what: Held, attempt: u32, status: u16, challenges: Vec<Challenge>, raw: Vec<String>, unseen: bool },
    /// A subscription ended in order without a final response, by this `notifications/cancelled`.
    Ended { id: Id, message: Message, status: u16, redirected: bool },
    /// What became of a notification or response that this client sent. `redirected` as for a failure. `stranger`: the origin that took it was
    /// not given the id of the session, because another origin issued that. **So its 2xx does not say that the server of the session has it**.
    /// Of the successes only one is what MCP names, see [`accepts_message`].
    Posted { post: ExchangeId, outcome: Result<u16, Failure>, redirected: bool, stranger: bool },
    /// The stream for messages outside a request is open. `gap`: it was open before, and the server had named no event to go on from,
    /// so **messages may be missing**. After `NotListening` that is so in any case.
    Listening { gap: bool },
    /// It is not, or not any more. `status` is 405 when the server offers none.
    NotListening { status: Option<u16> },
    /// The server accepted `initialize`, and this host cannot see whether it opened a session. If it did, it will refuse what
    /// follows ([`Failure::Unseen`]), and the session goes on there after this client was closed, since nobody can name it.
    SessionUnseen,
    /// The server answered `refusals` messages of this session in a row with 400. Some servers say so of a session that they do not know,
    /// and then **every later message in it fails as well**. The page gives that meaning to 404 only, so the session is not given up
    /// here. A new `initialize`, on a new client, begins another one.
    SessionDoubtful { refusals: u32 },
    /// The server answered the GET for messages outside a request with 404, and nothing had been sent in this session but its beginning. The page
    /// says that the session is over then, and that a new one has to be begun. A server without that stream should say 405, and some say 404,
    /// so **a new session is begun once, and the stream is not asked for in it**. Until [`Delivery::Reopened`] a message in the session is
    /// refused with [`Refused::NotInitialized`]. [`Delivery::SessionLost`]: there is no new session.
    Reopening,
    /// The new session is open, with the same version and the same capabilities. **The server offers no stream,** so what it has to say
    /// outside a request will not come.
    Reopened,
    /// The DELETE of a session was answered with a redirect that is not followed. **The session may go on at its server.** `origin`: where
    /// the redirect led to, if it named a usable address. Nothing was sent there.
    NotEnded { status: u16, origin: Option<String> },
    /// The session is gone, or was given up because an answer in it came from another address. The next message must be
    /// `initialize`.
    SessionLost,
    /// `origin` asked for credentials and did not get them, because a redirect led there. It comes for every message, also for the GET of a
    /// stream, whose own outcome does not name the cause.
    Withheld { status: u16, origin: String },
    /// This limit of the host is why messages outside a request are lost: `max_event_id` or `max_message`. What it means for the stream
    /// follows. For a call its failure says it.
    Limited { setting: &'static str },
    /// Something the server sent was not used.
    Dropped { what: Dropped, text: String },
    /// Everything is closed. `status` is that of the DELETE, if there was one and it named the session. That of a session whose
    /// `initialize` nobody waited for is not told.
    Closed { status: Option<u16> },
}

/// Why nothing was sent. In every case no action was given out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    Unreadable(Unreadable),
    /// A 2025-11-25 message before `initialize` was answered (2025-11-25, Lifecycle).
    NotInitialized,
    /// The session was lost and no new one was opened (2025-11-25, Session Management).
    SessionLost,
    /// The host's policy forbids the address of this client. There is no client, and nothing was opened.
    Forbidden,
    /// `initialize` was already sent.
    AlreadyInitialized,
    /// 2026-07-28 clients send no responses.
    ResponseNotAllowed,
    /// A request with this id is still open.
    IdInUse,
    /// A field that is not legal, that belongs to the exchange, or a version that contradicts the message or session.
    Field(String),
    Closed,
    /// No such request is open.
    Unknown,
    /// `initialize` must not be cancelled. [`Client::abandon`] stops waiting.
    NotCancellable,
    /// A call with a `task` member is cancelled with `tasks/cancel`. [`Client::abandon`] stops waiting.
    UseTasksCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// A request. Its outcome comes as `Answer`, `Failed` or `Ended`.
    Request,
    /// A notification or response. Its outcome comes as `Posted`.
    Post(ExchangeId),
    /// The caller's `notifications/cancelled` closed the exchange instead, or named a request that is already over.
    Nothing,
}

/// How long to wait for the rest of an answer after its stream broke. A server can forget an answer and accept every poll,
/// and MCP names no limit. So the host has to choose, and nothing chooses for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Within(Millis),
    /// The call can wait for ever, unless it has a time limit of its own.
    Unlimited,
}
impl Limit {
    fn from(self, now: Millis) -> Option<Millis> {
        match self {
            Self::Within(limit) => Some(now.saturating_add(limit)),
            Self::Unlimited => None,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    /// The most bytes of one message, as a JSON body or as the data of one event.
    pub max_message: usize,
    /// The longest id of an event that is kept, to ask for the rest of a stream from there. `None`: every id that a field can carry.
    /// MCP names no limit, so with one the answers of a server that uses longer ids are lost when a connection breaks. There is one
    /// copy for each stream, and `max_message` bounds it already.
    pub max_event_id: Option<usize>,
    /// How much of the text of a refusal is read and kept. A refusal in JSON is read up to `max_message`, because it can
    /// be the answer.
    pub max_refusal: usize,
    /// Open the GET stream of 2025-11-25 once the server accepted `notifications/initialized` (2025-11-25, Listening for Messages from the Server),
    /// as [`opens_session`] has it.
    pub listen: bool,
    /// The first wait before a reconnection when the server sent no `retry`. It doubles up to 32 times this value.
    pub reconnect_ms: Millis,
    /// Reconnections in a row that were refused or broke before they were accepted. An accepted one starts from 0.
    pub attempts: u32,
    /// How long a server may take over what costs no call. A resumed stream without a single byte for so long is asked for again.
    /// A notification or an answer that has no outcome after so long is closed, its outcome is [`Failure::Lost`], and it is never sent
    /// again. That time begins when the host says that the message has left ([`Client::on_uploaded`]), or with the head of a response that
    /// comes earlier. It begins anew when a redirect leads the message on, and goes on while the body of a refusal does. A server that works on
    /// a notification before it answers needs a longer time here.
    ///
    /// **Before that it limits a message that gets stuck**: when the system has taken none of its bytes for so long, counted from the last
    /// ones ([`Client::on_uploading`]), the outcome is the same. **The message may have arrived in part.** A slow line is not cut off. A call has
    /// only the limits of its caller. `None`: none of these has an end of its own.
    pub stale_ms: Option<Millis>,
    /// How long a notification or an answer may take to leave, from the connection to its last byte. `None`, the default: as long as the line
    /// needs, while it takes something at all. The outcome is [`Failure::Lost`], because the server may have a part of it, and it is never sent
    /// again.
    pub upload_ms: Option<Millis>,
    /// How long a call may go without an event with data after its stream broke, over all reconnections. Then the reply counts
    /// as lost.
    pub resumed: Limit,
    /// Sent with every message, such as `Authorization`, until a redirect leads that message to another origin.
    pub fields: Fields,
    /// The most redirects of one request in a row, and never more than [`MOST_REDIRECTS`]. With 0 none is followed.
    pub redirects: u32,
    /// Asked about the address of the client and about every redirect. Without one every address is allowed. It must not call this
    /// client.
    pub policy: Option<Policy>,
    /// Asked before `policy`, which has to agree as well, when a redirect leads an answer to a third origin. `None`, the default: it does
    /// not go there. It must not call this client.
    pub astray: Option<Passing>,
    /// Whether the host can reach `https` addresses. [`crate::host::Reach::client`] sets it.
    pub https: bool,
}
impl Config {
    /// Every other member has a value that suits most hosts.
    pub fn new(resumed: Limit) -> Self {
        Self {
            max_message: 16 << 20,
            max_event_id: None,
            max_refusal: 64 << 10,
            listen: true,
            reconnect_ms: 1000,
            attempts: 5,
            stale_ms: Some(60_000),
            upload_ms: None,
            resumed,
            fields: Fields::new(),
            redirects: MOST_REDIRECTS,
            policy: None,
            astray: None,
            https: true,
        }
    }

    /// The host's word on this address.
    pub fn allows(&self, visit: &Visit<'_>) -> bool {
        self.policy.as_ref().is_none_or(|Policy(policy)| policy(visit))
    }
}

impl fmt::Debug for Config {
    /// The names of the fields without their values, because some are secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = fields::Names(&self.fields);
        f.debug_struct("Config").field("fields", &names).field("policy", &self.policy).finish_non_exhaustive()
    }
}

/// Choices for one message.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The fields that repeat the message, complete and encoded: under 2026-07-28 `MCP-Protocol-Version`, `Mcp-Method`,
    /// `Mcp-Name` and `Mcp-Param-*`. They are the caller's, who knows the tool. A missing one is not noticed here, and
    /// the server refuses the request.
    pub fields: Fields,
    /// For a request: how long it may take, from here to its answer. **Without it a request can wait for ever,** also when the server stops reading
    /// in the middle of it, because [`Config::stale_ms`] holds for messages without an answer only.
    pub timeout_ms: Option<Millis>,
    /// A last word, such as an answer that a server waits for: it may still begin after [`Client::close`], which awaits its end. One that
    /// waits for new authorization at the close, or is refused for want of it afterwards, does not go again.
    /// **Everything else that has not begun by then never goes.**
    pub parting: bool,
    /// For a notification or an answer: when the server wants new authorization for it, that is its outcome, and it is not kept
    /// ([`Delivery::Paused`]). For a caller that sends it again itself.
    pub once: bool,
    /// Somebody's answer to a question, or a state of a server, is in the message. A redirect to any origin but the client's own and that of
    /// the asker then needs [`Config::astray`].
    pub answers: Option<Asker>,
}

/// Fields that belong to the exchange. Every `Mcp-` name does too.
const OWNED: [&str; 9] = [
    "accept",
    "connection",
    "content-length",
    "content-type",
    "expect",
    "host",
    "last-event-id",
    "transfer-encoding",
    "upgrade",
];

/// The names of those fields that a host cannot give, because the exchange writes them itself or their text cannot be sent. For whoever has to
/// know that before [`Client::renew`].
pub fn unusable(given: &Fields) -> impl Iterator<Item = &str> {
    given.iter().filter_map(|(name, value)| {
        let lower = name.to_ascii_lowercase();
        let owned = OWNED.contains(&lower.as_str()) || lower.starts_with("mcp-");
        (owned || !fields::is_token(name) || !fields::is_plain(value)).then_some(name.as_str())
    })
}

fn check_host_fields(given: &Fields) -> Result<(), Refused> {
    match unusable(given).next() {
        Some(name) => Err(Refused::Field(name.to_owned())),
        None => Ok(()),
    }
}

/// Where a stream can be taken up again.
#[derive(Clone, Debug, Default)]
struct Line {
    /// Empty when there is none, or none that can be sent back ([`place`]).
    last_id: Arc<str>,
    /// The latest id was longer than this host keeps.
    cut: bool,
    /// How often its GET was refused since a message came on it last. Accepted and closed without one changes nothing.
    denials: u32,
    retry: Option<Millis>,
    attempts: u32,
    wake: Option<Millis>,
    /// It was open before.
    opened: bool,
    /// No data came since the last GET was accepted.
    quiet: bool,
    /// Waiting for [`Client::renew`].
    paused: bool,
}

#[derive(Clone, Debug)]
struct Call {
    era: Era,
    method: String,
    /// It has a `task` member.
    task: bool,
    exchange: Option<ExchangeId>,
    /// The session it was sent in, for 2025-11-25.
    session: u64,
    parting: bool,
    line: Line,
    /// The GET that resumes is given up and made again from then on. For a refused request: its body is not awaited any longer.
    stale_at: Option<Millis>,
    /// The reply counts as lost from then on.
    lost_at: Option<Millis>,
    timeout_at: Option<Millis>,
    /// The stream came from the origin of the session, so it can be taken up there.
    at_home: bool,
    /// Another server or path had the request before, and nobody knows what it did.
    redirected: bool,
    /// This is the client's own `initialize` for a session in place of another one, and this is how that one began. The caller hears nothing of
    /// its answer.
    again: Option<Box<Beginning>>,
}
impl Call {
    fn is_listen(&self) -> bool {
        self.era == Era::Modern && self.method == "subscriptions/listen"
    }
}

/// What a session began with. It is there while nothing else was sent in the session and no stream was open, so that the same can be said once more.
#[derive(Clone, Debug)]
struct Beginning {
    /// With the caller's fields that repeat it, like the other message.
    initialize: (Message, Fields),
    /// The version and the capabilities that the server answered with.
    agreed: Option<(String, String)>,
    initialized: Option<(Message, Fields)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Purpose {
    /// The POST of a request.
    Call(Id),
    /// A GET that takes up the stream of a request.
    Resume(Id),
    /// A notification or response. `true` for `notifications/initialized`.
    Post(bool),
    /// The client's own `notifications/initialized` in a session that it began in place of another one.
    Reopen,
    /// The GET for messages outside a request.
    Listen,
    Delete,
    /// The POST of an `initialize` that nobody waits for any more. The head of its answer may name a session.
    Orphan,
    /// The DELETE for such a session.
    Discard,
}

#[derive(Debug)]
enum Stage {
    Waiting,
    Json(Vec<u8>),
    Events(Decoder),
    /// `denied`: the status asks for authorization, and only a result in the body could contradict it.
    Refusal {
        status: u16,
        body: Vec<u8>,
        limit: usize,
        json: bool,
        denied: Option<Failure>,
    },
}

/// What an exchange sends, wherever it goes.
#[derive(Clone, Debug)]
struct Sending {
    verb: Verb,
    /// Without the host's fields and those of the session.
    fields: Fields,
    body: Option<String>,
    /// The id of the last event, if a stream is taken up again.
    last_id: Arc<str>,
}

#[derive(Debug)]
struct Exchange {
    purpose: Purpose,
    stage: Stage,
    status: u16,
    /// The session that the request belongs to.
    within: Option<u64>,
    /// The same, if the request carried its id.
    session: Option<u64>,
    /// It belongs to a session whose id this host may have missed.
    unseen: bool,
    address: Arc<Address>,
    /// The first exchange of this message, by which the caller knows it, if this is not the first.
    first: Option<ExchangeId>,
    /// How many redirects led here.
    hops: u32,
    /// Whether the host's fields are left out, because this message was sent to another origin.
    bare: bool,
    /// The body is kept until the head has come.
    sending: Sending,
    /// Why this redirect is the end.
    unfollowed: Unfollowed,
    /// How often this message was refused for want of authorization.
    denials: u32,
    /// Its refusal is its outcome.
    once: bool,
    /// The origin of whoever asked, if the message is an answer.
    answers: Option<String>,
    /// For [`Purpose::Discard`]: the origin that gave the session, and its id.
    gone: Option<Gone>,
    /// It goes to an origin that does not have the session, and so without its id.
    stranger: bool,
    /// The host said that the whole request has left, or a head came.
    left: bool,
    /// Bytes of it may have left. It begins anew when it is sent once more.
    begun: bool,
    /// It may begin after the client was closed ([`Options::parting`]).
    last: bool,
    /// Whoever sent it has gone, so it does not begin anew ([`Client::take_back`]).
    taken_back: bool,
    /// It answers a request of the server.
    reply: bool,
    /// For a message without an answer: the outcome counts as lost from then on ([`Config::upload_ms`] until it has left, and then
    /// [`Config::stale_ms`]). `None` until [`Client::time_posts`].
    stale_at: Option<Millis>,
    /// For the same messages, on their way: the outcome counts as lost then if no more bytes go until that moment. `None` until the first ones went.
    stuck_at: Option<Millis>,
}

struct Gone {
    home: String,
    id: String,
}
impl fmt::Debug for Gone {
    /// Without the id.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gone").field("home", &self.home).finish_non_exhaustive()
    }
}
impl Exchange {
    fn known_as(&self, own: ExchangeId) -> ExchangeId {
        self.first.unwrap_or(own)
    }

    /// It goes out from here once more, and its time begins again.
    fn leaves_again(&mut self) {
        (self.begun, self.left, self.stale_at) = (false, false, None);
    }

    /// Nothing of it is on its way any more, and from here on it is the server's turn.
    fn has_left(&mut self) {
        (self.begun, self.left, self.stale_at, self.stuck_at) = (true, true, None, None);
    }

    /// No server has a byte of it, and none had it before a redirect.
    fn never_began(&self) -> bool {
        !self.begun && self.first.is_none()
    }

    /// It serves the end, or it is about something that has begun. So it may begin although the client was closed.
    fn may_follow_a_stop(&self) -> bool {
        self.last || matches!(self.purpose, Purpose::Resume(_) | Purpose::Delete | Purpose::Discard)
    }

    /// A message that is no call, so nobody else has a limit for it.
    fn is_timed(&self) -> bool {
        matches!(self.purpose, Purpose::Post(_) | Purpose::Reopen)
    }

    fn is_denied(&self) -> bool {
        matches!(self.stage, Stage::Refusal { denied: Some(_), .. })
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Session {
    /// `initialize` was not sent, or was refused.
    None,
    /// `initialize` is open. The id is known once the head of its answer is.
    Opening(Option<String>),
    Ready {
        id: Option<String>,
        version: String,
    },
    Lost,
}
impl fmt::Debug for Session {
    /// Without the id.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Opening(_) => "Opening",
            Self::Ready { .. } => "Ready",
            Self::Lost => "Lost",
        })
    }
}

/// A session that is still open at its server although its client has gone ([`Client::leave_session`]). [`Client::ending`] ends it later. **Whoever
/// has the id may be able to use the session, and the fields hold the credentials,** so a host that stores these keeps them as it keeps a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct LeftSession {
    /// The configured address, where every message starts.
    pub address: Arc<Address>,
    /// The origin that opened the session. Only this one gets the id.
    pub home: String,
    pub id: String,
    /// The version that was agreed on.
    pub version: String,
    /// The host's fields as they were last, with new authorization. A host may put newer ones here.
    pub fields: Fields,
}
impl fmt::Debug for LeftSession {
    /// Without the id, without the query of the address and without any value of a field.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = fields::Names(&self.fields);
        let mut shown = f.debug_struct("LeftSession");
        shown.field("address", &self.address).field("home", &self.home).field("version", &self.version);
        shown.field("fields", &names).finish_non_exhaustive()
    }
}

/// A client of one MCP endpoint.
#[derive(Debug)]
pub struct Client {
    /// Where every message starts.
    endpoint: Arc<Address>,
    config: Config,
    /// The origin that opened the session. The session id and the ids of events belong to it.
    home: String,
    session: Session,
    /// Counts the sessions, so that what belongs to an earlier one is known.
    generation: u64,
    /// Whether the host may have missed the id of the present session.
    unseen: bool,
    /// How many messages of this session were answered with 400 in a row.
    refusals: u32,
    beginning: Option<Beginning>,
    calls: BTreeMap<Id, Call>,
    exchanges: BTreeMap<ExchangeId, Exchange>,
    listening: Option<Line>,
    /// Messages that wait for new authorization, by the name that the caller knows, each with its refusal.
    kept: BTreeMap<ExchangeId, (Exchange, Failure)>,
    /// Since when the host may not read.
    withheld: Option<Millis>,
    next: u64,
    actions: VecDeque<Action>,
    closed: bool,
    /// The session stays open at the server ([`Client::leave_session`]).
    leaves: bool,
    /// Every answer to the server is a last word ([`Client::finish_replies`]).
    finishes: bool,
    /// The end of the session was sent, or there was none.
    parted: bool,
}

impl Client {
    pub fn new(endpoint: impl Into<Arc<Address>>, config: Config) -> Result<Self, Refused> {
        check_host_fields(&config.fields)?;
        let endpoint = endpoint.into();
        if !config.allows(&Visit::First(&endpoint)) {
            return Err(Refused::Forbidden);
        }
        Ok(Self {
            home: endpoint.origin(),
            endpoint,
            config,
            session: Session::None,
            generation: 0,
            unseen: false,
            refusals: 0,
            beginning: None,
            calls: BTreeMap::new(),
            exchanges: BTreeMap::new(),
            listening: None,
            kept: BTreeMap::new(),
            withheld: None,
            next: 1,
            actions: VecDeque::new(),
            closed: false,
            leaves: false,
            finishes: false,
            parted: false,
        })
    }

    /// A client that ends this session and does nothing else. It is closed from the beginning: its first action is the DELETE, and
    /// [`Delivery::Closed`] has the status. Of `config` all but the fields counts, `policy` too.
    pub fn ending(left: &LeftSession, config: Config) -> Result<Self, Refused> {
        let config = Config { fields: left.fields.clone(), ..config };
        let mut client = Self::new(left.address.clone(), config)?;
        client.home.clone_from(&left.home);
        client.session = Session::Ready { id: Some(left.id.clone()), version: left.version.clone() };
        client.close();
        Ok(client)
    }

    /// Replace all of the host's fields. What was paused goes on: [`Client::deadline`] is due at once. The time of a message that is sent again
    /// begins with the next call that names the time, such as [`Client::reading`]. [`crate::driver::Driver`] makes that call.
    pub fn set_fields(&mut self, fields: Fields) -> Result<(), Refused> {
        check_host_fields(&fields)?;
        self.config.fields = fields;
        self.go_on();
        Ok(())
    }

    /// Take these in place of the host's fields of the same name, for example after a new token was obtained. The others stay, and what was
    /// paused goes on. Like the first ones they go to the client's own origin only.
    pub fn renew(&mut self, fields: Fields) -> Result<(), Refused> {
        check_host_fields(&fields)?;
        self.config.fields.retain(|(old, _)| !fields.iter().any(|(name, _)| name.eq_ignore_ascii_case(old)));
        self.config.fields.extend(fields);
        self.go_on();
        Ok(())
    }

    fn go_on(&mut self) {
        let lines = self.calls.values_mut().map(|call| &mut call.line).chain(self.listening.as_mut());
        for line in lines.filter(|line| line.paused) {
            line.paused = false;
            line.wake = Some(0);
        }
        for (post, (mut exchange, _)) in std::mem::take(&mut self.kept) {
            // Like every message it starts at the configured address, and with the credentials.
            exchange.address = self.endpoint.clone();
            exchange.first = Some(post);
            exchange.hops = 0;
            exchange.bare = false;
            exchange.leaves_again();
            self.launch(exchange);
        }
    }

    /// There is no new authorization for this. A call is lost, the stream for other messages is over, and a message has its refusal as its
    /// outcome. `false`: it was not waiting, and nothing changes.
    pub fn give_up(&mut self, what: &Held) -> bool {
        match what {
            Held::Call(id) => {
                let waits = self.calls.get(id).is_some_and(|call| call.line.paused);
                if waits {
                    self.fail(id, Failure::Lost, Ran::Unknown);
                }
                waits
            }
            Held::Listen => {
                let waits = self.listening.as_ref().is_some_and(|line| line.paused);
                if waits {
                    self.listening = None;
                    self.deliver(Delivery::NotListening { status: None });
                }
                waits
            }
            Held::Post(post) | Held::Reply(post) => {
                let Some((exchange, refusal)) = self.kept.remove(post) else { return false };
                self.deliver(Delivery::Posted {
                    post: *post,
                    outcome: Err(refusal),
                    redirected: exchange.hops > 0,
                    stranger: false,
                });
                true
            }
        }
    }

    /// Open the stream for messages outside a request, also when it ended for good before. Nothing happens when it is
    /// open or will be opened anyway.
    pub fn listen(&mut self) -> Result<Sent, Refused> {
        match &self.session {
            _ if self.closed => Err(Refused::Closed),
            Session::Lost => Err(Refused::SessionLost),
            Session::None | Session::Opening(_) => Err(Refused::NotInitialized),
            Session::Ready { .. } => {
                if self.listening.is_none() {
                    self.listening = Some(Line::default());
                    self.open_stream(Arc::default(), Purpose::Listen);
                }
                Ok(Sent::Nothing)
            }
        }
    }

    pub fn next_action(&mut self) -> Option<Action> {
        if self.actions.is_empty() && self.closed && !self.parted {
            self.part();
        }
        self.actions.pop_front()
    }

    /// The 2025-11-25 version that was agreed on.
    pub fn version(&self) -> Option<&str> {
        match &self.session {
            Session::Ready { version, .. } => Some(version),
            _ => None,
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        match &self.session {
            Session::Ready { id, .. } | Session::Opening(id) => id.as_deref(),
            _ => None,
        }
    }

    // ---- sending ----

    /// Send one message. Its revision follows from the message: a version in `params._meta` means 2026-07-28.
    pub fn send(&mut self, now: Millis, text: &str, options: Options) -> Result<Sent, Refused> {
        if self.closed {
            return Err(Refused::Closed);
        }
        let message = Message::parse(text).map_err(Refused::Unreadable)?;
        let stated = message.stated_version().map_err(Refused::Unreadable)?;
        let (once, last) = (options.once, options.parting);
        let answers = options.answers.as_ref().map(|asker| match asker {
            Asker::Home => self.endpoint.origin(),
            Asker::Origin(origin) => Address::parse(origin).map_or_else(|| origin.clone(), |origin| origin.origin()),
        });
        let sent = match message.kind.clone() {
            Kind::Request { method, .. } if method == "initialize" => self.send_request(now, &message, None, options),
            Kind::Request { .. } => self.send_request(now, &message, stated, options),
            Kind::Notification { method } if method == "notifications/cancelled" => {
                let id = message.id_at(&["params", "requestId"]).ok_or(Refused::Unreadable(Unreadable::NotRpc))?;
                match self.stop(&id, Some(&message)) {
                    // It is over already. A notice about it may cross its answer, so this is no fault.
                    Err(Refused::Unknown) => Ok(Sent::Nothing),
                    other => other,
                }
            }
            Kind::Notification { method } => match stated {
                Some(version) => {
                    let own = repeated(options.fields, Some(&version), true)?;
                    Ok(Sent::Post(self.post(&message, own, Purpose::Post(false), false)))
                }
                None => {
                    let purpose = Purpose::Post(method == "notifications/initialized");
                    self.send_in_session(&message, options.fields, purpose)
                }
            },
            Kind::Success { .. } | Kind::Error { .. } => match &self.session {
                Session::None => Err(Refused::ResponseNotAllowed),
                _ => self.send_in_session(&message, options.fields, Purpose::Post(false)),
            },
        };
        let exchange = match &sent {
            Ok(Sent::Post(post)) => Some(*post),
            Ok(Sent::Request) => message.id_at(&["id"]).and_then(|id| self.calls.get(&id)?.exchange),
            _ => None,
        };
        // It has not left yet, because nobody has taken the actions.
        if let Some(exchange) = exchange.and_then(|exchange| self.exchanges.get_mut(&exchange)) {
            (exchange.once, exchange.answers) = (once, answers);
            exchange.reply = matches!(message.kind, Kind::Success { .. } | Kind::Error { .. });
            // Never taken away: a notice that gives up a call is a last word already, whoever sends it.
            exchange.last |= last || exchange.reply && self.finishes;
        }
        self.time_posts(now);
        sent
    }

    fn send_in_session(&mut self, message: &Message, given: Fields, purpose: Purpose) -> Result<Sent, Refused> {
        match &self.session {
            Session::Ready { .. } => {}
            Session::Lost => return Err(Refused::SessionLost),
            Session::None | Session::Opening(_) => return Err(Refused::NotInitialized),
        }
        let mut own = self.session_fields();
        own.extend(repeated(given.clone(), self.version(), false)?);
        // A second one replaces the first, which was refused and so said nothing.
        self.beginning = self.beginning.take().filter(|_| purpose == Purpose::Post(true));
        if let Some(begun) = &mut self.beginning {
            begun.initialized = Some((message.clone(), given));
        }
        Ok(Sent::Post(self.post(message, own, purpose, true)))
    }

    fn send_request(
        &mut self,
        now: Millis,
        message: &Message,
        stated: Option<String>,
        options: Options,
    ) -> Result<Sent, Refused> {
        let Kind::Request { id, method } = message.kind.clone() else {
            return Err(Refused::Unreadable(Unreadable::NotRpc));
        };
        if self.calls.contains_key(&id) {
            return Err(Refused::IdInUse);
        }
        let initialize = method == "initialize";
        let era = if stated.is_some() { Era::Modern } else { Era::Legacy };
        let mut own = match &stated {
            Some(_) => Fields::new(),
            None if initialize => match &self.session {
                Session::None | Session::Lost => Fields::new(),
                Session::Opening(_) | Session::Ready { .. } => return Err(Refused::AlreadyInitialized),
            },
            None => match &self.session {
                Session::Ready { .. } => self.session_fields(),
                Session::Opening(_) if method == "ping" => self.session_fields(),
                Session::Lost => return Err(Refused::SessionLost),
                Session::None | Session::Opening(_) => return Err(Refused::NotInitialized),
            },
        };
        let version = stated.as_deref().or(self.version());
        own.extend(repeated(options.fields.clone(), version, era == Era::Modern)?);
        if initialize {
            self.begin_session();
            let initialize = (message.clone(), options.fields);
            self.beginning = Some(Beginning { initialize, agreed: None, initialized: None });
        } else if era == Era::Legacy {
            self.beginning = None;
        }
        let in_session = era == Era::Legacy && !initialize;
        let exchange = self.post(message, own, Purpose::Call(id.clone()), in_session);
        let call = Call {
            era,
            method,
            task: era == Era::Legacy && matches!(message.at(&["params", "task"]), Ok(Some(_))),
            exchange: Some(exchange),
            session: self.generation,
            parting: options.parting,
            line: Line::default(),
            stale_at: None,
            lost_at: None,
            timeout_at: options.timeout_ms.map(|limit| now.saturating_add(limit)),
            at_home: true,
            redirected: false,
            again: None,
        };
        self.calls.insert(id, call);
        Ok(Sent::Request)
    }

    fn begin_session(&mut self) {
        self.stop_listening();
        self.session = Session::Opening(None);
        self.generation += 1;
        self.unseen = false;
        self.refusals = 0;
    }

    // ---- a new session in place of one that the server did not know ----

    /// How the present session began, if it can begin once more: the server answered 404 to the GET in it, and nothing else was said there.
    fn can_reopen(&mut self, exchange: &Exchange) -> Option<Beginning> {
        let present = exchange.session == Some(self.generation) && self.in_session() && !self.closed;
        let begun = self.beginning.take().filter(|_| present)?;
        let free = begun.initialize.0.id_at(&["id"]).is_some_and(|id| !self.calls.contains_key(&id));
        (free && begun.agreed.is_some() && begun.initialized.is_some()).then_some(begun)
    }

    fn reopen(&mut self, now: Millis, begun: Beginning) {
        let (message, given) = begun.initialize.clone();
        let Kind::Request { id, method } = message.kind.clone() else { return };
        self.deliver(Delivery::Reopening);
        self.begin_session();
        // They were used once already.
        let own = repeated(given, None, false).unwrap_or_default();
        let exchange = self.post(&message, own, Purpose::Call(id.clone()), false);
        let call = Call {
            era: Era::Legacy,
            method,
            task: false,
            exchange: Some(exchange),
            session: self.generation,
            parting: false,
            line: Line::default(),
            stale_at: None,
            lost_at: None,
            // It costs no call, and the caller has no other limit for it.
            timeout_at: self.config.stale_ms.map(|limit| now.saturating_add(limit)),
            at_home: true,
            redirected: false,
            again: Some(Box::new(begun)),
        };
        self.calls.insert(id, call);
    }

    /// The server answered the client's own `initialize`. The caller has read the first answer, so this one has to say the same.
    fn reopened(&mut self, begun: Beginning, answer: &Message) {
        let same = match (agreed(answer), &begun.agreed) {
            (Some((version, capabilities)), Some((earlier, before))) => {
                version == *earlier && crate::json::same(&capabilities, before)
            }
            _ => false,
        };
        let again = begun.initialized.filter(|_| same);
        let sent = again.is_some_and(|(message, given)| self.send_in_session(&message, given, Purpose::Reopen).is_ok());
        if !sent {
            self.not_reopened();
        }
    }

    /// There is no new session. One that the server has named is ended.
    fn not_reopened(&mut self) {
        let named = self.session_id().map(str::to_owned);
        if self.in_session() {
            self.lose_session(Some(self.generation));
        } else {
            self.session = Session::Lost;
            self.deliver(Delivery::SessionLost);
        }
        if let Some(session) = named {
            self.discard(self.home.clone(), session);
        }
    }

    /// Whether the caller knows nothing of this call.
    fn is_own(&self, call: &Id) -> bool {
        self.calls.get(call).is_some_and(|call| call.again.is_some())
    }

    /// `MCP-Protocol-Version`, if it is known (2025-11-25, Protocol Version Header). The session id depends on where the request goes, see
    /// [`Client::launch`].
    fn session_fields(&self) -> Fields {
        self.version().map(|version| (fields::VERSION.to_owned(), version.to_owned())).into_iter().collect()
    }

    fn post(&mut self, message: &Message, own: Fields, purpose: Purpose, in_session: bool) -> ExchangeId {
        let mut fields = vec![
            (fields::CONTENT_TYPE.to_owned(), fields::JSON.to_owned()),
            (fields::ACCEPT.to_owned(), format!("{}, {}", fields::JSON, fields::EVENTS)),
        ];
        fields.extend(own);
        self.open(Verb::Post, fields, Some(message.line()), purpose, in_session)
    }

    fn open(
        &mut self,
        verb: Verb,
        fields: Fields,
        body: Option<String>,
        purpose: Purpose,
        in_session: bool,
    ) -> ExchangeId {
        self.start(Sending { verb, fields, body, last_id: Arc::default() }, purpose, in_session)
    }

    fn open_stream(&mut self, last_id: Arc<str>, purpose: Purpose) -> ExchangeId {
        let mut fields = vec![(fields::ACCEPT.to_owned(), fields::EVENTS.to_owned())];
        fields.extend(self.session_fields());
        self.start(Sending { verb: Verb::Get, fields, body: None, last_id }, purpose, true)
    }

    /// Every message starts at the configured address, whatever happened to an earlier one.
    fn start(&mut self, sending: Sending, purpose: Purpose, in_session: bool) -> ExchangeId {
        let exchange = self.begin(sending, purpose, in_session);
        self.launch(exchange)
    }

    fn begin(&self, sending: Sending, purpose: Purpose, in_session: bool) -> Exchange {
        Exchange {
            purpose,
            stage: Stage::Waiting,
            status: 0,
            within: in_session.then_some(self.generation),
            session: None,
            unseen: in_session && self.unseen,
            address: self.endpoint.clone(),
            first: None,
            hops: 0,
            bare: false,
            sending,
            unfollowed: Unfollowed::Status,
            denials: 0,
            once: false,
            answers: None,
            gone: None,
            stranger: false,
            left: false,
            begun: false,
            last: false,
            taken_back: false,
            reply: false,
            stale_at: None,
            stuck_at: None,
        }
    }

    /// Delete a session whose `initialize` nobody waits for. `home` gave it. It may be older than the present one.
    fn discard(&mut self, home: String, id: String) {
        let sending = Sending { verb: Verb::Delete, fields: Fields::new(), body: None, last_id: Arc::default() };
        let mut exchange = self.begin(sending, Purpose::Discard, false);
        exchange.gone = Some(Gone { home, id });
        self.launch(exchange);
    }

    /// Send this to its address, with the fields that may go there.
    fn launch(&mut self, mut exchange: Exchange) -> ExchangeId {
        let id = ExchangeId(self.next);
        self.next += 1;
        let origin = exchange.address.origin();
        // Not even when it comes back to the first server.
        exchange.bare |= origin != self.endpoint.origin();
        exchange.session = None;
        exchange.stranger = exchange.within.is_some() && origin != self.home && self.session_id().is_some();
        let Sending { verb, mut fields, body, last_id } = exchange.sending.clone();
        if exchange.within.is_some() && origin == self.home {
            if let Some(session) = self.session_id() {
                fields.push((fields::SESSION.to_owned(), session.to_owned()));
                exchange.session = exchange.within;
            }
            if !last_id.is_empty() {
                fields.push((fields::LAST_EVENT_ID.to_owned(), last_id.to_string()));
            }
        }
        if let Some(gone) = exchange.gone.as_ref().filter(|gone| gone.home == origin) {
            fields.push((fields::SESSION.to_owned(), gone.id.clone()));
        }
        if !exchange.bare {
            fields.extend(self.config.fields.iter().cloned());
        }
        let (address, bare) = (exchange.address.clone(), exchange.bare);
        self.exchanges.insert(id, exchange);
        self.actions.push_back(Action::Open { exchange: id, address, request: Request { verb, fields, body }, bare });
        id
    }

    // ---- redirects ----

    /// Where a redirect leads, if this client follows it. The host hears of each one. `named` is the address that `location` names.
    fn next_address(
        &self,
        exchange: &Exchange,
        head: &Head,
        location: Option<&str>,
        named: Option<Address>,
    ) -> Result<Arc<Address>, Unfollowed> {
        let next = self.permitted(exchange, head.status, named).and_then(|next| match self.reaches(exchange, &next) {
            true => Ok(next),
            false => Err(Unfollowed::Refused),
        });
        let to = next.as_ref().ok();
        let redirect = Redirect { status: head.status, from: &exchange.address, location, to };
        let agreed = self.config.allows(&Visit::Redirect(redirect));
        match next {
            Ok(_) if !agreed => Err(Unfollowed::Refused),
            next => next.map(Arc::new),
        }
    }

    /// Whether this message may go there as far as it answers somebody. An answer goes to the client's own server first, so that one is no
    /// third party.
    fn reaches(&self, exchange: &Exchange, to: &Address) -> bool {
        let Some(asker) = &exchange.answers else { return true };
        let origin = to.origin();
        if origin == *asker || origin == self.endpoint.origin() {
            return true;
        }
        let astray = Astray { from: &exchange.address, to, asker };
        self.config.astray.as_ref().is_some_and(|Passing(passing)| passing(&astray))
    }

    fn permitted(&self, exchange: &Exchange, status: u16, named: Option<Address>) -> Result<Address, Unfollowed> {
        // The others would turn a POST or DELETE into a GET, which is another request.
        match (status, exchange.sending.verb) {
            (307 | 308, _) | (301 | 302, Verb::Get | Verb::Delete) | (303, Verb::Get) => {}
            _ => return Err(Unfollowed::Status),
        }
        let next = named.ok_or(Unfollowed::Location)?;
        if exchange.address.secure && !next.secure {
            return Err(Unfollowed::Insecure);
        }
        if next.secure && !self.config.https {
            return Err(Unfollowed::Location);
        }
        // Only the server that has the session can end it. The configured one had this DELETE already.
        let home = match &exchange.purpose {
            Purpose::Delete => Some(&self.home),
            Purpose::Discard => exchange.gone.as_ref().map(|gone| &gone.home),
            _ => None,
        };
        if home.is_some_and(|home| next.origin() != *home && next.origin() != self.endpoint.origin()) {
            return Err(Unfollowed::Refused);
        }
        if exchange.hops >= self.config.redirects.min(MOST_REDIRECTS) {
            return Err(Unfollowed::TooMany);
        }
        if exchange.within.is_some_and(|session| session != self.generation || !self.in_session()) {
            return Err(Unfollowed::SessionLost);
        }
        if (self.closed || exchange.taken_back) && !exchange.may_follow_a_stop() {
            return Err(Unfollowed::Closed);
        }
        Ok(next)
    }

    /// The same message at the next address. The limits of its call go on. A message without an answer has its time anew.
    fn follow(&mut self, id: ExchangeId, mut exchange: Exchange, to: Arc<Address>) {
        self.actions.push_back(Action::Close { exchange: id });
        exchange.address = to;
        exchange.first = Some(exchange.known_as(id));
        exchange.hops += 1;
        exchange.leaves_again();
        let call = match &exchange.purpose {
            Purpose::Call(call) | Purpose::Resume(call) => Some(call.clone()),
            _ => None,
        };
        let next = self.launch(exchange);
        if let Some(call) = call.and_then(|call| self.calls.get_mut(&call)) {
            call.exchange = Some(next);
            call.redirected = true;
        }
    }

    // ---- cancelling ----

    /// Cancel a request in the way of its revision: 2026-07-28 closes the response, 2025-11-25 sends
    /// `notifications/cancelled`. Nothing more is delivered for it. Neither promises that the work stopped. **A request that has not begun never
    /// goes, and the server is told nothing**. That holds for every request, also for one that must not be cancelled once it is there.
    pub fn cancel(&mut self, id: &Id, reason: Option<&str>) -> Result<Sent, Refused> {
        let reason = reason.map(|reason| format!(r#","reason":{}"#, crate::json::quote(reason))).unwrap_or_default();
        let text = format!(
            r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":{}{reason}}}}}"#,
            id.json()
        );
        let notice = Message::parse(&text).map_err(Refused::Unreadable)?;
        self.stop(id, Some(&notice))
    }

    /// Stop waiting without telling the server, for the two cases where it must not be told.
    pub fn abandon(&mut self, id: &Id) -> Result<Sent, Refused> {
        self.stop(id, None)
    }

    /// Take back what this call or message still has to do, because whoever sent it has gone and the client goes on. `true`: it had not begun, so
    /// it is dropped and nothing is delivered for it. `false`: it may have left and goes on, but it does not begin anew, neither after a redirect
    /// nor with new authorization. Or it has its outcome already.
    pub fn take_back(&mut self, what: &Held) -> bool {
        let open = match what {
            Held::Call(id) => self.calls.get(id).filter(|call| call.again.is_none()).and_then(|call| call.exchange),
            Held::Post(post) | Held::Reply(post) => {
                if self.kept.remove(post).is_some() {
                    return true;
                }
                self.exchanges.iter().find(|(id, exchange)| exchange.known_as(**id) == *post).map(|(id, _)| *id)
            }
            Held::Listen => None,
        };
        let sends = |exchange: &&mut Exchange| matches!(exchange.purpose, Purpose::Call(_) | Purpose::Post(_));
        let Some(exchange) = open.and_then(|open| self.exchanges.get_mut(&open)).filter(sends) else { return false };
        if exchange.begun {
            (exchange.taken_back, exchange.once) = (true, true);
            return false;
        }
        self.close_exchange(open);
        if let Held::Call(id) = what
            && let Some(call) = self.calls.remove(id)
        {
            self.not_initialized(&call);
        }
        true
    }

    /// The answers to the server may still begin after the client was closed, as with [`Options::parting`]: those that were given so far, and those
    /// that are given from now on. For work that goes on at the server without a caller, and may wait for one of them.
    pub fn finish_replies(&mut self) {
        self.finishes = true;
        self.exchanges.values_mut().filter(|exchange| exchange.reply).for_each(|exchange| exchange.last = true);
    }

    /// Whether the server of this call has nothing of it.
    fn never_began(&self, call: &Call) -> bool {
        let exchange = call.exchange.and_then(|open| self.exchanges.get(&open));
        exchange.is_some_and(|exchange| matches!(exchange.purpose, Purpose::Call(_)) && exchange.never_began())
    }

    fn stop(&mut self, id: &Id, notice: Option<&Message>) -> Result<Sent, Refused> {
        let call = self.calls.get(id).filter(|call| call.again.is_none()).ok_or(Refused::Unknown)?;
        let mut sent = Sent::Nothing;
        let notice = notice.filter(|_| !self.never_began(call));
        if let (Era::Legacy, Some(notice)) = (call.era, notice) {
            if call.method == "initialize" {
                return Err(Refused::NotCancellable);
            }
            if call.task {
                return Err(Refused::UseTasksCancel);
            }
            // The notice goes first. Closing a stream is no cancellation under this revision.
            if !self.closed && call.session == self.generation && self.in_session() {
                let own = self.session_fields();
                let post = self.post(notice, own, Purpose::Post(false), true);
                if let Some(exchange) = self.exchanges.get_mut(&post) {
                    exchange.last = true;
                }
                sent = Sent::Post(post);
            }
        }
        if let Some(call) = self.calls.remove(id) {
            self.let_go(&call);
            self.not_initialized(&call);
        }
        Ok(sent)
    }

    /// Nobody waits for this call any more. An `initialize` that has begun can still open a session, so its exchange stays until the head
    /// says whether there is one to delete.
    fn let_go(&mut self, call: &Call) {
        let opens = call.method == "initialize" && call.era == Era::Legacy;
        let exchange = call.exchange.and_then(|open| self.exchanges.get_mut(&open));
        let awaits = |exchange: &&mut Exchange| {
            exchange.begun && matches!((&exchange.purpose, &exchange.stage), (Purpose::Call(_), Stage::Waiting))
        };
        match exchange.filter(|_| opens).filter(awaits) {
            Some(exchange) => {
                exchange.purpose = Purpose::Orphan;
                exchange.sending.body = None;
            }
            None => self.close_exchange(call.exchange),
        }
    }

    fn in_session(&self) -> bool {
        matches!(self.session, Session::Ready { .. } | Session::Opening(_))
    }

    /// An `initialize` ended without a result. Only its own session goes with it, and the server is told if it named one.
    fn not_initialized(&mut self, call: &Call) {
        let own = call.method == "initialize" && call.era == Era::Legacy && call.session == self.generation;
        if own
            && matches!(self.session, Session::Opening(_))
            && let Session::Opening(Some(session)) = std::mem::replace(&mut self.session, Session::None)
        {
            self.discard(self.home.clone(), session);
        }
    }

    fn stop_listening(&mut self) {
        self.listening = None;
        let open = self.exchanges.iter().filter(|(_, exchange)| exchange.purpose == Purpose::Listen);
        let streams: Vec<ExchangeId> = open.map(|(id, _)| *id).collect();
        for stream in streams {
            self.close_exchange(Some(stream));
        }
    }

    fn close_exchange(&mut self, exchange: Option<ExchangeId>) {
        if let Some(exchange) = exchange
            && self.exchanges.remove(&exchange).is_some()
        {
            self.actions.push_back(Action::Close { exchange });
        }
    }

    /// End everything. **What has not begun never goes** ([`Client::begins`]), except a last word ([`Options::parting`]) and what ends the session.
    /// Open requests fail with [`Failure::Closed`]. A last request and notices that have begun are awaited, then the session is deleted
    /// (2025-11-25, Session Management). Under 2025-11-25 this does not cancel the open requests: a caller that wants that says so before, with
    /// [`Client::cancel`].
    pub fn close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        let all = std::mem::take(&mut self.calls);
        // Nobody will bring new authorization, so the end awaits nothing that waits for it.
        let goes_on = |call: &Call| call.parting && !call.line.paused;
        let (last, open): (BTreeMap<_, _>, BTreeMap<_, _>) = all.into_iter().partition(|(_, call)| goes_on(call));
        self.calls = last;
        for (id, call) in open {
            let ran = if self.never_began(&call) { Ran::No } else { Ran::Unknown };
            self.let_go(&call);
            if call.again.is_some() {
                continue;
            }
            let (failure, redirected) = (Failure::Closed, call.redirected);
            self.deliver(Delivery::Failed { id, failure, ran, era: None, redirected });
        }
        for (post, (exchange, refusal)) in std::mem::take(&mut self.kept) {
            self.deliver(Delivery::Posted {
                post,
                outcome: Err(refusal),
                redirected: exchange.hops > 0,
                stranger: false,
            });
        }
        self.stop_listening();
        let waits = |exchange: &Exchange| !exchange.begun && !exchange.may_follow_a_stop();
        let waiting = self.exchanges.iter().filter(|(_, exchange)| waits(exchange));
        for id in waiting.map(|(id, _)| *id).collect::<Vec<_>>() {
            let Some(exchange) = self.exchanges.remove(&id) else { continue };
            self.actions.push_back(Action::Close { exchange: id });
            // The other kind is the client's own, for a session that it began once more. Nobody waits for that one, and the end follows.
            if matches!(exchange.purpose, Purpose::Post(_)) {
                self.deliver(Delivery::Posted {
                    post: exchange.known_as(id),
                    outcome: Err(if exchange.never_began() { Failure::NotSent } else { Failure::Lost }),
                    redirected: exchange.hops > 0,
                    stranger: false,
                });
            }
        }
    }

    /// Go away and **leave the session open at the server**: no DELETE is sent. An answer to the server that is on its way may come to its end,
    /// because the server waits for it, also if it has not begun. Everything else is closed at once, and what has not left by then never does. For
    /// a session in which work goes on that somebody was told of. `None`: there is no session with an id, or it is not open yet, or the client was
    /// closed before. Then this is [`Client::close`].
    pub fn leave_session(&mut self) -> Option<LeftSession> {
        let left = match &self.session {
            Session::Ready { id: Some(id), version } if !self.closed => LeftSession {
                address: self.endpoint.clone(),
                home: self.home.clone(),
                id: id.clone(),
                version: version.clone(),
                fields: self.config.fields.clone(),
            },
            _ => {
                self.close();
                return None;
            }
        };
        self.calls.values_mut().for_each(|call| call.parting = false);
        self.finish_replies();
        self.close();
        let open = self.exchanges.iter().filter(|(_, exchange)| !exchange.reply);
        let open: Vec<ExchangeId> = open.map(|(id, _)| *id).collect();
        for exchange in open {
            self.close_exchange(Some(exchange));
        }
        self.leaves = true;
        Some(left)
    }

    /// The session ends after the notices of this client are through. A DELETE could overtake them. And a session that nobody waits for is
    /// deleted as well.
    fn part(&mut self) {
        let awaited = |exchange: &Exchange| {
            matches!(exchange.purpose, Purpose::Post(_) | Purpose::Reopen | Purpose::Orphan | Purpose::Discard)
        };
        let posting = self.exchanges.values().any(awaited);
        if posting || !self.calls.is_empty() {
            return;
        }
        self.parted = true;
        // Also one whose `initialize` was given up after the server named the session.
        if self.session_id().is_some() && !self.leaves {
            let own = self.session_fields();
            self.open(Verb::Delete, own, None, Purpose::Delete, true);
        } else {
            self.deliver(Delivery::Closed { status: None });
        }
    }

    // ---- reports of the host ----

    /// Whether this request may begin. **A host asks right before its first byte, and with `false` it sends nothing.** From `true` on it counts as
    /// one that may have left, whatever comes of it. So nothing that the client was closed for, or that was cancelled, goes afterwards.
    /// [`crate::host::Gate`] asks this for a host with several threads.
    pub fn begins(&mut self, id: ExchangeId) -> bool {
        let exchange = self.exchanges.get_mut(&id);
        exchange.map(|exchange| exchange.begun = true).is_some()
    }

    /// The system took more bytes of this request, and has not all of them yet. With [`Config::stale_ms`] a message gets stuck when that does not
    /// happen again for so long. The time begins with the first report, so the connection is not counted. **A host that never says it has no
    /// such limit.** It may say it less often than bytes go, if it does so much more often than `stale_ms`.
    pub fn on_uploading(&mut self, now: Millis, id: ExchangeId) {
        self.begins(id);
        let from = self.withheld.unwrap_or(now);
        let exchange = self.exchanges.get_mut(&id).filter(|exchange| !exchange.left && exchange.is_timed());
        if let Some(exchange) = exchange {
            exchange.stuck_at = self.config.stale_ms.map(|limit| from.saturating_add(limit));
        }
    }

    /// The answers to the server that are on their way, as [`Client::send`] named them.
    pub(crate) fn replies(&self) -> impl Iterator<Item = (ExchangeId, bool)> + '_ {
        let replies = self.exchanges.iter().filter(|(_, exchange)| exchange.reply);
        replies.map(|(id, exchange)| (exchange.known_as(*id), exchange.hops > 0))
    }

    /// The whole request has left this host, with the last byte of its body. **The time of the server begins now**, and that of a stream
    /// that is taken up begins anew. A host that cannot know this, such as one with `fetch`, says it as soon as it has begun, and then
    /// `stale_ms` has to be long enough for the way as well. If it never says it, there is no such time before the head.
    pub fn on_uploaded(&mut self, now: Millis, id: ExchangeId) {
        let Some(exchange) = self.exchanges.get_mut(&id).filter(|exchange| !exchange.left) else { return };
        exchange.has_left();
        if let Purpose::Resume(call) = &exchange.purpose {
            let from = self.withheld.unwrap_or(now);
            if let Some(call) = self.calls.get_mut(call) {
                call.stale_at = self.config.stale_ms.map(|limit| from.saturating_add(limit));
            }
        }
        self.time_posts(now);
    }

    pub fn on_head(&mut self, now: Millis, id: ExchangeId, head: &Head) {
        let Some(mut exchange) = self.exchanges.remove(&id) else { return };
        if !exchange.left {
            // The server did not wait for the rest.
            exchange.has_left();
        }
        if head.followed != Some(false) {
            return self.elsewhere(id, exchange, head.followed.is_some());
        }
        if exchange.purpose == Purpose::Orphan {
            // Following a redirect could open a session.
            self.actions.push_back(Action::Close { exchange: id });
            let session = fields::one(&head.fields, fields::SESSION).ok().flatten();
            if let Some(session) = session.filter(|session| fields::is_session_id(session)) {
                self.discard(exchange.address.origin(), session.to_owned());
            }
            return;
        }
        exchange.status = head.status;
        if (300..400).contains(&head.status) {
            let location = fields::one(&head.fields, "Location").ok().flatten();
            let named = location.and_then(|location| exchange.address.join(location));
            let origin = named.as_ref().map(Address::server);
            match self.next_address(&exchange, head, location, named) {
                Ok(next) => return self.follow(id, exchange, next),
                Err(why) => exchange.unfollowed = why,
            }
            if matches!(exchange.purpose, Purpose::Delete | Purpose::Discard) {
                self.deliver(Delivery::NotEnded { status: head.status, origin });
            }
        }
        if !matches!(exchange.purpose, Purpose::Post(_)) {
            exchange.sending.body = None;
        }
        let message = matches!(exchange.purpose, Purpose::Call(_) | Purpose::Post(_));
        if message && exchange.session == Some(self.generation) && self.in_session() {
            match head.status {
                200..300 => self.refusals = 0,
                400 => {
                    self.refusals += 1;
                    self.deliver(Delivery::SessionDoubtful { refusals: self.refusals });
                }
                _ => {}
            }
        }
        match exchange.purpose.clone() {
            Purpose::Post(initialized) => {
                let outcome = match self.refusal(&exchange, head) {
                    Some(refusal @ Failure::Authorization { .. }) if !self.closed && !exchange.once => {
                        self.actions.push_back(Action::Close { exchange: id });
                        let post = exchange.known_as(id);
                        exchange.denials += 1;
                        self.pause(Held::Post(post), exchange.denials, &refusal);
                        self.kept.insert(post, (exchange, refusal));
                        return;
                    }
                    Some(failure) => Err(failure),
                    None if (200..300).contains(&head.status) => Ok(head.status),
                    None => {
                        exchange.sending.body = None;
                        exchange.stage = self.refusal_stage(head, None);
                        self.exchanges.insert(id, exchange);
                        return;
                    }
                };
                self.actions.push_back(Action::Close { exchange: id });
                let accepted = outcome.is_ok();
                let redirected = exchange.hops > 0;
                let stranger = accepted && exchange.stranger;
                self.deliver(Delivery::Posted { post: exchange.known_as(id), outcome, redirected, stranger });
                let opened = initialized && opens_session(head.status);
                if opened && self.config.listen && !self.closed && self.listening.is_none() {
                    self.listening = Some(Line::default());
                    self.open_stream(Arc::default(), Purpose::Listen);
                }
            }
            Purpose::Delete => {
                self.actions.push_back(Action::Close { exchange: id });
                self.session = Session::None;
                // Without the id of the session nothing was ended.
                self.deliver(Delivery::Closed { status: exchange.session.map(|_| head.status) });
            }
            Purpose::Orphan | Purpose::Discard => self.actions.push_back(Action::Close { exchange: id }),
            Purpose::Reopen => {
                self.actions.push_back(Action::Close { exchange: id });
                match head.status {
                    status if opens_session(status) => self.deliver(Delivery::Reopened),
                    // It has not even this one, so there is nothing to end.
                    404 => self.lose_session(exchange.within),
                    _ => self.not_reopened(),
                }
            }
            Purpose::Listen => self.listen_head(now, id, exchange, head),
            Purpose::Call(call) => self.call_head(now, id, exchange, head, call),
            Purpose::Resume(call) => self.resume_head(now, id, exchange, head, call),
        }
    }

    /// Nothing in this response counts, not even its status.
    fn elsewhere(&mut self, id: ExchangeId, exchange: Exchange, known: bool) {
        self.actions.push_back(Action::Close { exchange: id });
        // Each further request would carry the credentials there again. After a DELETE nothing more is sent anyway.
        if exchange.purpose != Purpose::Delete {
            self.lose_session(exchange.within);
        }
        let failure = Failure::Elsewhere { known };
        let post = exchange.known_as(id);
        match exchange.purpose {
            Purpose::Call(call) => self.fail(&call, failure, Ran::Unknown),
            // As for every other end of that GET.
            Purpose::Resume(call) => self.fail(&call, Failure::Lost, Ran::Unknown),
            // It is not certain that there was one, but nothing speaks against it.
            Purpose::Post(_) => {
                self.deliver(Delivery::Posted { post, outcome: Err(failure), redirected: true, stranger: false })
            }
            Purpose::Listen => {
                self.listening = None;
                self.deliver(Delivery::NotListening { status: None });
            }
            Purpose::Delete => {
                self.session = Session::None;
                self.deliver(Delivery::Closed { status: None });
            }
            // The session was ended above.
            Purpose::Reopen | Purpose::Orphan | Purpose::Discard => {}
        }
    }

    /// Send nothing more in this session. An earlier one may be long replaced.
    fn lose_session(&mut self, session: Option<u64>) {
        if session == Some(self.generation) && self.in_session() {
            self.session = Session::Lost;
            self.beginning = None;
            self.stop_listening();
            self.deliver(Delivery::SessionLost);
            let of_it = |(post, (exchange, _)): (&ExchangeId, &(Exchange, Failure))| {
                (exchange.within == session).then_some(*post)
            };
            let gone: Vec<ExchangeId> = self.kept.iter().filter_map(of_it).collect();
            for post in gone {
                let redirected = self.kept.remove(&post).is_some_and(|(exchange, _)| exchange.hops > 0);
                self.deliver(Delivery::Posted {
                    post,
                    outcome: Err(Failure::SessionGone),
                    redirected,
                    stranger: false,
                });
            }
        }
    }

    /// Tell the caller that this waits, and why.
    fn pause(&mut self, what: Held, attempt: u32, refusal: &Failure) {
        if let Failure::Authorization { status, challenges, raw, unseen } = refusal.clone() {
            self.deliver(Delivery::Paused { what, attempt, status, challenges, raw, unseen });
        }
    }

    /// The end of the body of a request that was refused for want of authorization, wherever it ends. Any other exchange comes back.
    fn end_denied(&mut self, exchange: Exchange) -> Option<Exchange> {
        let (call, failure) = match (&exchange.purpose, &exchange.stage) {
            (Purpose::Call(call), Stage::Refusal { denied: Some(refusal), body, .. }) => {
                (call.clone(), doubted(refusal.clone(), body))
            }
            _ => return Some(exchange),
        };
        self.fail(&call, failure, Ran::Unknown);
        None
    }

    fn refusal_stage(&self, head: &Head, denied: Option<Failure>) -> Stage {
        let kind = fields::all(&head.fields, fields::CONTENT_TYPE).next().unwrap_or_default();
        let json = fields::media_type(kind) == fields::JSON;
        let limit = if json { self.config.max_message } else { self.config.max_refusal };
        Stage::Refusal { status: head.status, body: Vec::new(), limit, json, denied }
    }

    /// The text of a refusal, for the local host. `unseen` is that of the exchange. A server that needs a session refuses a
    /// message without one with 400.
    fn refused(&self, status: u16, body: &[u8], unseen: bool) -> Failure {
        let kept = &body[..body.len().min(self.config.max_refusal)];
        let body = String::from_utf8_lossy(kept).into_owned();
        match unseen && status == 400 {
            true => Failure::Unseen { field: fields::SESSION, status, body },
            false => Failure::Status { status, body },
        }
    }

    /// What a status alone decides. The session is ended here when the server says that it is gone.
    fn refusal(&mut self, exchange: &Exchange, head: &Head) -> Option<Failure> {
        let raw: Vec<String> = fields::all(&head.fields, "WWW-Authenticate").map(str::to_owned).collect();
        match head.status {
            300..=399 => Some(Failure::Redirect {
                status: Some(head.status),
                location: fields::one(&head.fields, "Location").ok().flatten().map(|to| Location(to.to_owned())),
                why: exchange.unfollowed,
            }),
            status @ (401 | 403) if status == 401 || !raw.is_empty() || head.partial => {
                let challenges = raw.iter().flat_map(|value| auth::challenges(value)).collect();
                if exchange.bare {
                    let origin = exchange.address.origin();
                    self.deliver(Delivery::Withheld { status, origin: origin.clone() });
                    return Some(Failure::Withheld { status, origin, challenges });
                }
                let unseen = raw.is_empty() && head.partial;
                Some(Failure::Authorization { status, challenges, raw, unseen })
            }
            404 if exchange.session.is_some() => {
                self.lose_session(exchange.session);
                Some(Failure::SessionGone)
            }
            _ => None,
        }
    }

    fn call_head(&mut self, now: Millis, id: ExchangeId, mut exchange: Exchange, head: &Head, call: Id) {
        if let Some(failure) = self.refusal(&exchange, head) {
            if matches!(failure, Failure::Authorization { .. }) {
                // Whoever reads it sends the request again, so its body is read first.
                exchange.stage = self.refusal_stage(head, Some(failure));
                self.exchanges.insert(id, exchange);
                if let Some(state) = self.calls.get_mut(&call) {
                    state.stale_at = self.config.stale_ms.map(|limit| now.saturating_add(limit));
                }
                return;
            }
            self.actions.push_back(Action::Close { exchange: id });
            // A session can end, and a token run out, after the work began.
            self.fail(&call, failure, Ran::Unknown);
            return;
        }
        let opening = self.calls.get(&call).is_some_and(|call| {
            let present = call.session == self.generation && matches!(self.session, Session::Opening(_));
            call.method == "initialize" && call.era == Era::Legacy && present
        });
        if opening {
            self.home = exchange.address.origin();
            match fields::one(&head.fields, fields::SESSION) {
                Ok(None) => self.unseen = head.partial,
                Ok(Some(session)) if fields::is_session_id(session) => {
                    self.session = Session::Opening(Some(session.to_owned()));
                }
                _ => {
                    self.actions.push_back(Action::Close { exchange: id });
                    self.fail(&call, Failure::Unreadable("the session id is not allowed"), Ran::Unknown);
                    return;
                }
            }
        }
        if !(200..300).contains(&head.status) {
            exchange.stage = self.refusal_stage(head, None);
            self.exchanges.insert(id, exchange);
            return;
        }
        let kind = fields::all(&head.fields, fields::CONTENT_TYPE).next().unwrap_or_default();
        exchange.stage = match fields::media_type(kind).as_str() {
            fields::JSON => Stage::Json(Vec::new()),
            fields::EVENTS => {
                let at_home = exchange.address.origin() == self.home;
                if let Some(state) = self.calls.get_mut(&call) {
                    state.at_home = at_home;
                }
                Stage::Events(Decoder::new(self.config.max_message))
            }
            _ => {
                self.actions.push_back(Action::Close { exchange: id });
                self.fail(&call, Failure::ContentType(kind.to_owned()), Ran::Unknown);
                return;
            }
        };
        self.exchanges.insert(id, exchange);
    }

    fn resume_head(&mut self, now: Millis, id: ExchangeId, mut exchange: Exchange, head: &Head, call: Id) {
        let good = (200..300).contains(&head.status);
        if good && is_event_stream(head) && exchange.address.origin() == self.home {
            if let Some(state) = self.calls.get_mut(&call) {
                (state.line.attempts, state.line.quiet) = (0, true);
                state.stale_at = self.config.stale_ms.map(|limit| now.saturating_add(limit));
                exchange.stage = Stage::Events(Decoder::resumed(self.config.max_message, state.line.last_id.clone()));
                self.exchanges.insert(id, exchange);
            }
            return;
        }
        self.actions.push_back(Action::Close { exchange: id });
        match self.refusal(&exchange, head) {
            // Nobody is asked for what the caller does not know, and nobody after the close.
            Some(refusal @ Failure::Authorization { .. }) if !self.is_own(&call) && !self.closed => {
                if let Some(state) = self.calls.get_mut(&call) {
                    (state.exchange, state.stale_at) = (None, None);
                    state.line.paused = true;
                    state.line.denials += 1;
                    let attempt = state.line.denials;
                    self.pause(Held::Call(call), attempt, &refusal);
                }
            }
            None if may_pass(head.status, true) => self.try_again(now, &call),
            // The request was accepted earlier. Whoever saw this status as the answer to it could send it again.
            _ => self.fail(&call, Failure::Lost, Ran::Unknown),
        }
    }

    fn listen_head(&mut self, now: Millis, id: ExchangeId, mut exchange: Exchange, head: &Head) {
        let good = (200..300).contains(&head.status);
        if good && is_event_stream(head) && exchange.address.origin() == self.home {
            let Some(line) = &mut self.listening else { return };
            self.beginning = None;
            (line.attempts, line.quiet) = (0, true);
            let gap = std::mem::replace(&mut line.opened, true) && line.last_id.is_empty();
            let own = gap && line.cut;
            exchange.stage = Stage::Events(Decoder::resumed(self.config.max_message, line.last_id.clone()));
            self.exchanges.insert(id, exchange);
            if own {
                self.deliver(Delivery::Limited { setting: "max_event_id" });
            }
            self.deliver(Delivery::Listening { gap });
            return;
        }
        self.actions.push_back(Action::Close { exchange: id });
        // A server without this stream should say 405.
        if let Some(begun) = (head.status == 404).then(|| self.can_reopen(&exchange)).flatten() {
            return self.reopen(now, begun);
        }
        let known = self.listening.as_ref().is_some_and(|line| line.opened);
        match self.refusal(&exchange, head) {
            Some(refusal @ Failure::Authorization { .. }) => {
                if let Some(line) = &mut self.listening {
                    line.paused = true;
                    line.denials += 1;
                    let attempt = line.denials;
                    self.pause(Held::Listen, attempt, &refusal);
                }
            }
            None if may_pass(head.status, known) => self.listen_again(now),
            _ => {
                self.listening = None;
                self.deliver(Delivery::NotListening { status: Some(head.status) });
            }
        }
    }

    /// Bytes of a response body, in pieces of any size.
    pub fn on_body(&mut self, now: Millis, id: ExchangeId, bytes: &[u8]) {
        let Some(mut exchange) = self.exchanges.remove(&id) else { return };
        if let Purpose::Resume(call) = &exchange.purpose
            && let Some(state) = self.calls.get_mut(call)
        {
            state.stale_at = self.config.stale_ms.map(|limit| now.saturating_add(limit));
        }
        let mut items = Vec::new();
        let mut cut = None;
        let mut failure = None;
        match &mut exchange.stage {
            Stage::Waiting => {}
            Stage::Refusal { status, body, limit, json, denied } => {
                let room = limit.saturating_sub(body.len());
                body.extend_from_slice(&bytes[..bytes.len().min(room)]);
                if bytes.len() > room {
                    match denied.take() {
                        // It may hold a result, and nobody will know.
                        Some(_) if *json => failure = Some(Failure::TooLarge),
                        Some(refusal) => failure = Some(doubted(refusal, body)),
                        None => cut = Some((*status, std::mem::take(body))),
                    }
                }
            }
            Stage::Json(body) => {
                if body.len() + bytes.len() > self.config.max_message {
                    failure = Some(Failure::TooLarge);
                } else {
                    body.extend_from_slice(bytes);
                }
            }
            Stage::Events(decoder) => {
                failure = decoder.feed(bytes, &mut items).err().map(|fault| match fault {
                    crate::sse::Fault::TooLarge => Failure::TooLarge,
                    crate::sse::Fault::NotUtf8 => Failure::Unreadable("the event stream is not UTF-8"),
                });
            }
        }
        if let Some((status, body)) = cut {
            failure = Some(self.refused(status, &body, exchange.unseen));
        }
        let purpose = exchange.purpose.clone();
        let status = exchange.status;
        self.exchanges.insert(id, exchange);
        for item in items {
            // An answer closes its exchange, and what follows it is not read.
            if !self.exchanges.contains_key(&id) {
                return;
            }
            self.item(now, id, status, &purpose, item);
        }
        if let Some(failure) = failure
            && self.exchanges.contains_key(&id)
        {
            self.break_off(id, &purpose, failure);
        }
    }

    /// The body of a response is complete.
    pub fn on_end(&mut self, now: Millis, id: ExchangeId) {
        let Some(exchange) = self.exchanges.remove(&id) else { return };
        let Some(exchange) = self.end_denied(exchange) else { return };
        let post = exchange.known_as(id);
        let led = exchange.hops > 0;
        match (exchange.purpose, exchange.stage) {
            (Purpose::Call(call), Stage::Json(body)) => {
                match read_answer(&body, &call) {
                    Ok(message) => self.answer(&call, message, exchange.status, exchange.address, led),
                    Err(why) => self.fail(&call, Failure::Unreadable(why), Ran::Unknown),
                };
            }
            (Purpose::Call(call), Stage::Refusal { status, body, .. }) => {
                let failure = self.refused(status, &body, exchange.unseen);
                match read_answer(&body, &call) {
                    // An error that names no request says less than that the session could not be named.
                    Ok(Message { kind: Kind::Error { id: None, .. }, .. })
                        if matches!(failure, Failure::Unseen { .. }) =>
                    {
                        self.fail(&call, failure, Ran::Unknown);
                    }
                    // A response of this call is its answer, whatever the status says.
                    Ok(message) => self.answer(&call, message, status, exchange.address, led),
                    Err(_) => self.fail(&call, failure, Ran::Unknown),
                }
            }
            (Purpose::Post(_), Stage::Refusal { status, body, .. }) => {
                let failure = self.refused(status, &body, exchange.unseen);
                self.deliver(Delivery::Posted { post, outcome: Err(failure), redirected: led, stranger: false });
            }
            (purpose, _) => self.interrupted(now, post, purpose, false, led),
        }
    }

    /// An exchange ended in another way.
    pub fn on_failure(&mut self, now: Millis, id: ExchangeId, failure: HostFailure) {
        let Some(exchange) = self.exchanges.remove(&id) else { return };
        let Some(exchange) = self.end_denied(exchange) else { return };
        let post = exchange.known_as(id);
        let led = exchange.hops > 0;
        if failure == HostFailure::HiddenRedirect {
            let redirect = Failure::Redirect { status: None, location: None, why: Unfollowed::Hidden };
            match exchange.purpose {
                Purpose::Call(call) => self.fail(&call, redirect, Ran::Unknown),
                Purpose::Resume(call) => self.fail(&call, Failure::Lost, Ran::Unknown),
                Purpose::Post(_) => {
                    self.deliver(Delivery::Posted { post, outcome: Err(redirect), redirected: led, stranger: false });
                }
                Purpose::Listen => {
                    self.listening = None;
                    self.deliver(Delivery::NotListening { status: None });
                }
                Purpose::Reopen => self.not_reopened(),
                Purpose::Delete => self.interrupted(now, post, Purpose::Delete, false, led),
                Purpose::Orphan | Purpose::Discard => {}
            }
            return;
        }
        // A head that arrived proves that the request was sent, whatever the host says. So does a redirect.
        let waiting = matches!(exchange.stage, Stage::Waiting) && exchange.first.is_none();
        self.interrupted(now, post, exchange.purpose, failure == HostFailure::NotSent && waiting, led);
    }

    fn interrupted(&mut self, now: Millis, post: ExchangeId, purpose: Purpose, not_sent: bool, led: bool) {
        let failure = if not_sent { Failure::NotSent } else { Failure::Lost };
        match purpose {
            Purpose::Call(call) if not_sent => self.fail(&call, failure, Ran::No),
            Purpose::Call(call) | Purpose::Resume(call) => self.try_again(now, &call),
            Purpose::Post(_) => {
                self.deliver(Delivery::Posted { post, outcome: Err(failure), redirected: led, stranger: false })
            }
            Purpose::Listen => self.listen_again(now),
            Purpose::Delete => {
                self.session = Session::None;
                self.deliver(Delivery::Closed { status: None });
            }
            Purpose::Reopen => self.not_reopened(),
            Purpose::Orphan | Purpose::Discard => {}
        }
    }

    // ---- streams ----

    fn item(&mut self, now: Millis, id: ExchangeId, status: u16, purpose: &Purpose, item: Item) {
        let call = match purpose {
            Purpose::Call(call) | Purpose::Resume(call) => Some(call),
            _ => None,
        };
        // 2026-07-28 streams cannot be resumed, so their ids and `retry` mean nothing (2026-07-28, Earlier Revisions).
        let (limit, longest) = (self.config.resumed, self.config.max_event_id);
        match call {
            Some(call) => {
                if let Some(state) = self.calls.get_mut(call).filter(|state| state.era == Era::Legacy)
                    && note(&mut state.line, &item, longest)
                    && state.lost_at.is_some()
                {
                    state.lost_at = limit.from(now);
                }
            }
            None => {
                if let Some(line) = &mut self.listening {
                    note(line, &item, longest);
                }
            }
        }
        if let Item::Event(event) = item {
            if event.is_message() {
                match Message::parse(&event.data) {
                    Ok(message) => {
                        let line = match call {
                            Some(call) => self.calls.get_mut(call).map(|state| &mut state.line),
                            None => self.listening.as_mut(),
                        };
                        if let Some(line) = line {
                            line.denials = 0;
                        }
                        self.message(id, status, call, message);
                    }
                    Err(_) => self.dropped(Dropped::Unreadable, event.data),
                }
            } else if !event.data.is_empty() {
                self.dropped(Dropped::EventName(event.name), event.data);
            }
        }
    }

    /// One message of an event stream. `call` is the request that the stream belongs to.
    fn message(&mut self, exchange: ExchangeId, status: u16, call: Option<&Id>, message: Message) {
        let state = call.and_then(|call| self.calls.get(call));
        let modern = state.is_some_and(|state| state.era == Era::Modern);
        let listen = state.is_some_and(Call::is_listen);
        let session = state.map_or(self.generation, |state| state.session);
        let before = state.is_some_and(|state| state.redirected);
        let open = self.exchanges.get(&exchange).map(|open| (open.address.clone(), open.hops > 0));
        let Some((from, led)) = open else { return };
        let redirected = before || led;
        // Another origin speaks for its own request only.
        let at_home = from.origin() == self.home;
        let on = call.filter(|call| !self.is_own(call)).cloned();
        match message.kind.clone() {
            Kind::Success { id } | Kind::Error { id: Some(id), .. } => {
                let ours = call == Some(&id);
                // Under 2025-11-25 another request of this session may be answered here.
                let same = |other: &Call| other.era == Era::Legacy && other.session == session;
                let other = !modern && at_home && self.calls.get(&id).is_some_and(same);
                if ours || other {
                    self.answer(&id, message, status, from, led);
                } else {
                    self.dropped(Dropped::Late, message.text().to_owned());
                }
            }
            Kind::Error { id: None, .. } => match call {
                Some(call) => self.answer(&call.clone(), message, status, from, led),
                None => self.dropped(Dropped::Late, message.text().to_owned()),
            },
            Kind::Request { .. } if modern => self.dropped(Dropped::ServerRequest, message.text().to_owned()),
            Kind::Request { .. } if session != self.generation || !at_home => {
                self.dropped(Dropped::OtherSession, message.text().to_owned());
            }
            Kind::Request { .. } => {
                self.deliver(Delivery::Message { message, on, status, from, redirected });
            }
            Kind::Notification { method } if modern && method == "notifications/cancelled" => {
                let named = message.id_at(&["params", "requestId"]);
                match call {
                    Some(call) if listen && named.as_ref() == Some(call) => {
                        self.calls.remove(call);
                        self.close_exchange(Some(exchange));
                        self.deliver(Delivery::Ended { id: call.clone(), message, status, redirected });
                    }
                    _ => self.dropped(Dropped::Cancelled, message.text().to_owned()),
                }
            }
            Kind::Notification { .. } => {
                if listen && message.id_at(&["params", "_meta", SUBSCRIPTION_ID]).as_ref() != call {
                    return self.dropped(Dropped::Untagged, message.text().to_owned());
                }
                self.deliver(Delivery::Message { message, on, status, from, redirected });
            }
        }
    }

    /// The stream of a request ended without its answer. Wait and take it up again, or give up. The request itself is
    /// never sent again.
    fn try_again(&mut self, now: Millis, id: &Id) {
        let (present, generation) = (self.in_session(), self.generation);
        let Some(call) = self.calls.get_mut(id) else { return };
        call.exchange = None;
        call.stale_at = None;
        if call.lost_at.is_none() {
            call.lost_at = self.config.resumed.from(now);
        }
        // The id of an event means something only in its own session.
        let resumable = present && call.session == generation && call.at_home;
        let possible = call.era == Era::Legacy && resumable && !call.line.last_id.is_empty();
        if !possible || call.line.attempts >= self.config.attempts {
            let own = resumable && call.line.cut;
            return self.fail(&id.clone(), if own { Failure::Unplaced } else { Failure::Lost }, Ran::Unknown);
        }
        wait(&mut call.line, now, self.config.reconnect_ms);
    }

    fn listen_again(&mut self, now: Millis) {
        let Some(line) = &mut self.listening else { return };
        if line.attempts >= self.config.attempts {
            self.listening = None;
            self.deliver(Delivery::NotListening { status: None });
        } else {
            wait(line, now, self.config.reconnect_ms);
        }
    }

    // ---- time ----

    /// Say whether the host may read at present. While it holds the servers up, because its caller is behind, silence proves
    /// nothing: the answer can be waiting in the connection. So every limit that judges a server stands still, and goes on
    /// with what was left. Saying the same thing again changes nothing.
    pub fn reading(&mut self, now: Millis, may: bool) {
        match (may, self.withheld) {
            (false, None) => self.withheld = Some(now),
            (true, Some(since)) => {
                self.withheld = None;
                let gone = now.saturating_sub(since);
                for call in self.calls.values_mut() {
                    for limit in [&mut call.stale_at, &mut call.lost_at, &mut call.timeout_at].into_iter().flatten() {
                        *limit = limit.saturating_add(gone);
                    }
                }
                for exchange in self.exchanges.values_mut() {
                    for limit in [&mut exchange.stale_at, &mut exchange.stuck_at].into_iter().flatten() {
                        *limit = limit.saturating_add(gone);
                    }
                }
            }
            _ => {}
        }
        self.time_posts(now);
    }

    /// The time of the messages that have just been sent begins: that of the way, or that of the server once they have left. While the
    /// host may not read, it begins with that pause, whose end adds the rest.
    fn time_posts(&mut self, now: Millis) {
        let from = self.withheld.unwrap_or(now);
        for exchange in self.exchanges.values_mut().filter(|exchange| exchange.is_timed()) {
            let limit = if exchange.left { self.config.stale_ms } else { self.config.upload_ms };
            if let Some(limit) = limit {
                exchange.stale_at.get_or_insert(from.saturating_add(limit));
            }
        }
    }

    /// The next moment at which [`Client::on_time`] has something to do.
    pub fn deadline(&self) -> Option<Millis> {
        [self.wake(), self.limit()].into_iter().flatten().min()
    }

    /// The next moment at which a stream is asked for again.
    pub fn wake(&self) -> Option<Millis> {
        let calls = self.calls.values().filter_map(|call| call.line.wake);
        calls.chain(self.listening.as_ref().and_then(|line| line.wake)).min()
    }

    /// The next moment at which a limit judges a server. A host that has not looked for bytes since then should do so first,
    /// and may call [`Client::on_wake`] meanwhile. [`crate::driver::Driver`] does both.
    pub fn limit(&self) -> Option<Millis> {
        let may = self.withheld.is_none();
        let limits = self.calls.values().flat_map(|call| [call.stale_at, call.lost_at, call.timeout_at]);
        let posts = self.exchanges.values().flat_map(|exchange| [exchange.stale_at, exchange.stuck_at]);
        limits.chain(posts).flatten().min().filter(|_| may)
    }

    pub fn on_time(&mut self, now: Millis) {
        // What a limit begins has its own moment, and is not part of this one.
        let awake = self.awake(now);
        if self.withheld.is_none() {
            self.judge(now);
        }
        self.take_up(now, awake);
        // A limit can have sent a notice.
        self.time_posts(now);
    }

    /// [`Client::on_time`] without the limits: take up the streams whose time has come.
    pub fn on_wake(&mut self, now: Millis) {
        let awake = self.awake(now);
        self.take_up(now, awake);
    }

    fn awake(&self, now: Millis) -> Vec<Id> {
        let awake = self.calls.iter().filter(|(_, call)| due(call.line.wake, now));
        awake.map(|(id, _)| id.clone()).collect()
    }

    fn judge(&mut self, now: Millis) {
        let ids: Vec<Id> = self.calls.keys().cloned().collect();
        for id in ids {
            let Some(call) = self.calls.get(&id) else { continue };
            let (era, exchange, redirected) = (call.era, call.exchange, call.redirected);
            let (over, lost, stale) = (due(call.timeout_at, now), due(call.lost_at, now), due(call.stale_at, now));
            let denied = exchange.filter(|open| self.exchanges.get(open).is_some_and(Exchange::is_denied));
            if let Some(open) = denied {
                // The server said no, and only the rest of its page is missing.
                if over || stale {
                    self.actions.push_back(Action::Close { exchange: open });
                    let exchange = self.exchanges.remove(&open);
                    exchange.and_then(|exchange| self.end_denied(exchange));
                }
            } else if over && call.again.is_some() {
                // The head can still come, and name a session to end.
                let call = call.clone();
                self.let_go(&call);
                self.fail(&id, Failure::TimedOut, Ran::Unknown);
            } else if over {
                let ran = if self.never_began(call) { Ran::No } else { Ran::Unknown };
                // `initialize` and task calls must not be cancelled, so waiting just stops.
                if self.cancel(&id, Some("time limit")).is_err() {
                    let _ = self.abandon(&id);
                }
                let era = (era == Era::Modern).then_some(EraSign::Unclear);
                let failure = Failure::TimedOut;
                self.deliver(Delivery::Failed { id, failure, ran, era, redirected });
            } else if lost {
                self.close_exchange(exchange);
                self.fail(&id, Failure::Silent, Ran::Unknown);
            } else if stale {
                self.close_exchange(exchange);
                self.try_again(now, &id);
            }
        }
        let is_due = |exchange: &Exchange| due(exchange.stale_at, now) || due(exchange.stuck_at, now);
        let posts = self.exchanges.iter().filter(|(_, exchange)| is_due(exchange));
        let posts: Vec<(ExchangeId, Purpose)> = posts.map(|(id, exchange)| (*id, exchange.purpose.clone())).collect();
        for (post, purpose) in posts {
            self.break_off(post, &purpose, Failure::Lost);
        }
    }

    fn take_up(&mut self, now: Millis, awake: Vec<Id>) {
        for id in awake {
            // A limit can have ended it.
            let Some(call) = self.calls.get_mut(&id) else { continue };
            call.line.wake = None;
            let (last_id, session) = (call.line.last_id.clone(), call.session);
            if session != self.generation || !self.in_session() {
                self.fail(&id, Failure::Lost, Ran::Unknown);
                continue;
            }
            let exchange = self.open_stream(last_id, Purpose::Resume(id.clone()));
            let stale_at = self.config.stale_ms.map(|limit| now.saturating_add(limit));
            if let Some(call) = self.calls.get_mut(&id) {
                (call.exchange, call.stale_at) = (Some(exchange), stale_at);
            }
        }
        if let Some(line) = &mut self.listening
            && due(line.wake, now)
        {
            line.wake = None;
            let last_id = line.last_id.clone();
            self.open_stream(last_id, Purpose::Listen);
        }
    }

    // ---- outcomes ----

    /// `led`: a redirect led to where the answer came from.
    fn answer(&mut self, id: &Id, message: Message, status: u16, from: Arc<Address>, led: bool) {
        let Some(call) = self.calls.remove(id) else { return };
        self.close_exchange(call.exchange);
        let own = call.method == "initialize" && call.era == Era::Legacy && call.session == self.generation;
        let opening = match &self.session {
            Session::Opening(session) if own => Some(session.clone()),
            _ => None,
        };
        if let Some(session) = opening {
            let version = match message.kind {
                Kind::Success { .. } => message.string_at(&["result", "protocolVersion"]).ok().flatten(),
                _ => None,
            };
            match version {
                // The version is repeated in a field, so it must be one that a field can hold.
                Some(version) if fields::is_session_id(&version) => {
                    self.session = Session::Ready { id: session, version }
                }
                _ => self.not_initialized(&call),
            }
            if self.unseen && self.in_session() {
                self.deliver(Delivery::SessionUnseen);
            }
        }
        if let Some(begun) = call.again {
            return self.reopened(*begun, &message);
        }
        if let Some(begun) = self.beginning.as_mut().filter(|_| own) {
            begun.agreed = agreed(&message);
        }
        let code = match &message.kind {
            Kind::Error { code, .. } => *code,
            _ => None,
        };
        let refused = matches!((status, code), (400, Some(-32020 | -32022)) | (404, Some(-32601)));
        let ran = if refused && call.era == Era::Modern && !call.redirected { Ran::Refused } else { Ran::Unknown };
        let era = (call.era == Era::Modern).then(|| era_of_answer(&call.method, &message, status));
        let redirected = call.redirected || led;
        self.deliver(Delivery::Answer { id: id.clone(), message, status, ran, era, from, redirected });
    }

    fn fail(&mut self, id: &Id, failure: Failure, ran: Ran) {
        let Some(call) = self.calls.remove(id) else { return };
        self.not_initialized(&call);
        if call.again.is_some() {
            return self.not_reopened();
        }
        let era = (call.era == Era::Modern).then_some(match &failure {
            Failure::Status { status, .. } => era_of_refusal(*status),
            // 403 with a challenge that asks for no scope is a refusal like any other.
            Failure::Authorization { status, challenges, unseen: false, .. }
                if !wants_authorization(*status, challenges) =>
            {
                EraSign::Legacy
            }
            _ => EraSign::Unclear,
        });
        let redirected = call.redirected || matches!(failure, Failure::Elsewhere { .. });
        self.deliver(Delivery::Failed { id: id.clone(), failure, ran, era, redirected });
    }

    /// A stream cannot be read further. It is closed and not resumed, since the same bytes would come again.
    fn break_off(&mut self, id: ExchangeId, purpose: &Purpose, failure: Failure) {
        let open = self.exchanges.get(&id);
        let (post, redirected) = open.map_or((id, false), |exchange| (exchange.known_as(id), exchange.hops > 0));
        self.close_exchange(Some(id));
        match purpose {
            Purpose::Call(call) | Purpose::Resume(call) => self.fail(call, failure, Ran::Unknown),
            Purpose::Listen => {
                self.listening = None;
                if failure == Failure::TooLarge {
                    self.deliver(Delivery::Limited { setting: "max_message" });
                }
                self.deliver(Delivery::NotListening { status: None });
            }
            Purpose::Post(_) => {
                self.deliver(Delivery::Posted { post, outcome: Err(failure), redirected, stranger: false })
            }
            Purpose::Reopen => self.not_reopened(),
            Purpose::Delete | Purpose::Orphan | Purpose::Discard => {}
        }
    }

    fn dropped(&mut self, what: Dropped, text: String) {
        self.deliver(Delivery::Dropped { what, text });
    }

    fn deliver(&mut self, delivery: Delivery) {
        self.actions.push_back(Action::Deliver(delivery));
    }
}

/// The version and the capabilities in an answer to `initialize`, the second as the server wrote them.
fn agreed(answer: &Message) -> Option<(String, String)> {
    let version = answer.string_at(&["result", "protocolVersion"]).ok().flatten()?;
    let capabilities = answer.at(&["result", "capabilities"]).ok()?.unwrap_or("{}");
    Some((version, capabilities.to_owned()))
}

/// The least wait after a poll that brought nothing. A server may name 0.
const QUIET_WAIT: Millis = 100;

fn due(moment: Option<Millis>, now: Millis) -> bool {
    moment.is_some_and(|moment| moment <= now)
}

/// The server's `retry` is the shortest wait. After a GET that brought nothing new it is never shorter than [`QUIET_WAIT`].
fn wait(line: &mut Line, now: Millis, first: Millis) {
    let doubled = first.saturating_mul(1 << line.attempts.min(5));
    let least = if line.quiet { QUIET_WAIT } else { 0 };
    line.attempts += 1;
    line.wake = Some(now.saturating_add(line.retry.unwrap_or(doubled).max(least)));
}

/// The id, or nothing if no field can carry it or the host keeps none so long. Then the place in the stream is not known. An earlier id
/// would bring again what came after it. `true`: only the host's limit is in the way.
fn place(id: &Arc<str>, longest: Option<usize>) -> (Arc<str>, bool) {
    let fits = fields::is_plain(id) && id.trim().len() == id.len();
    let cut = fits && longest.is_some_and(|longest| id.len() > longest);
    (if fits && !cut { id.clone() } else { Arc::default() }, cut)
}

/// What a refusal for want of authorization is worth with this body. A result in it says the opposite of the status, so nobody knows
/// whether the request ran.
fn doubted(refusal: Failure, body: &[u8]) -> Failure {
    let is_result = |text: &str| Message::parse(text).is_ok_and(|message| matches!(message.kind, Kind::Success { .. }));
    let mut events = Vec::new();
    // Whatever it says of itself. A page of any other kind holds no event with a result.
    let _ = Decoder::new(body.len()).feed(body, &mut events);
    let told = events.iter().any(|item| matches!(item, Item::Event(event) if is_result(&event.data)));
    if told || std::str::from_utf8(body).is_ok_and(is_result) {
        return Failure::Unreadable("a result came with the status of a refusal");
    }
    refusal
}

/// Whether new authorization can lead further: 401, or a Bearer challenge that names a missing scope. Any other 403 is a refusal for
/// another reason. Nothing else here decides that.
pub fn wants_authorization(status: u16, challenges: &[Challenge]) -> bool {
    let scope =
        |challenge: &Challenge| challenge.is_bearer() && challenge.parameter("error") == Some("insufficient_scope");
    status == 401 || status == 403 && challenges.iter().any(scope)
}

/// Whether the server accepted a notification or an answer with this status. 2025-11-25: it "MUST return HTTP status code 202 Accepted with no
/// body". Any other success says that the message arrived, and not what became of it.
pub fn accepts_message(status: u16) -> bool {
    status == 202
}

/// Whether a session goes on after this answer to `notifications/initialized`: after every success. 202 is a duty of the server, and MCP
/// does not say what a client does without it. Its GET has no condition. A server that says 200 or 204 works, and without the
/// stream its messages beside a call would be lost without a word.
pub fn opens_session(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Keep what a resumption needs. `true` when the item brought data. An event without data only names a new place to go on
/// from, and a server that has forgotten the answer can send one on every poll.
fn note(line: &mut Line, item: &Item, longest: Option<usize>) -> bool {
    match item {
        Item::Retry(wait) => line.retry = Some(*wait),
        Item::Comment => {}
        Item::Id(id) | Item::Event(Event { id, .. }) => (line.last_id, line.cut) = place(id, longest),
    }
    let news = matches!(item, Item::Event(event) if !event.data.is_empty());
    line.quiet &= !news;
    news
}

/// The caller's fields that repeat the message. `version` is the one that the message or the session has.
fn repeated(given: Fields, version: Option<&str>, modern: bool) -> Result<Fields, Refused> {
    let mut own = Fields::new();
    for (name, value) in given {
        let lower = name.to_ascii_lowercase();
        let legal = fields::is_token(&name) && fields::is_plain(&value);
        match lower.as_str() {
            _ if !legal => return Err(Refused::Field(name)),
            // Written here for every exchange.
            "accept" | "content-type" => {}
            "mcp-protocol-version" if version != Some(value.as_str()) => return Err(Refused::Field(name)),
            // The session's own is written with its id.
            "mcp-protocol-version" if !modern => {}
            "mcp-session-id" => return Err(Refused::Field(name)),
            other if other.starts_with("mcp-") => own.push((name, value)),
            _ => return Err(Refused::Field(name)),
        }
    }
    Ok(own)
}

fn is_event_stream(head: &Head) -> bool {
    fields::all(&head.fields, fields::CONTENT_TYPE)
        .next()
        .is_some_and(|kind| fields::media_type(kind) == fields::EVENTS)
}

/// A failure of a GET that another attempt may not meet. Our choice. 409 to a stream that is taken up again comes from a server that
/// has not noticed yet that the old connection is gone. To a new stream it means that there is one already.
fn may_pass(status: u16, taken_up: bool) -> bool {
    matches!(status, 408 | 429 | 500..600) || taken_up && status == 409
}

/// The JSON-RPC response in a body, when it belongs to this request.
fn read_answer(body: &[u8], call: &Id) -> Result<Message, &'static str> {
    let text = std::str::from_utf8(body).map_err(|_| "the answer is not UTF-8")?;
    let message = Message::parse(text).map_err(|_| "the answer is no JSON-RPC message")?;
    match &message.kind {
        Kind::Success { id } | Kind::Error { id: Some(id), .. } if id == call => Ok(message),
        Kind::Error { id: None, .. } => Ok(message),
        Kind::Success { .. } | Kind::Error { .. } => Err("the answer has another id"),
        Kind::Request { .. } | Kind::Notification { .. } => Err("the answer is no response"),
    }
}

fn era_of_answer(method: &str, message: &Message, status: u16) -> EraSign {
    match &message.kind {
        Kind::Error { code: Some(-32022..=-32020), .. } => EraSign::Modern,
        // A modern server has to know the discovery itself.
        Kind::Error { code: Some(-32601), .. } if status == 404 && method != "server/discover" => EraSign::Modern,
        Kind::Error { code, .. } if (200..300).contains(&status) => {
            // A modern server implements discovery, and answers an unknown method with 404.
            if *code == Some(-32601) || method == "server/discover" { EraSign::Legacy } else { EraSign::Unclear }
        }
        Kind::Error { .. } => era_of_refusal(status),
        _ => match message.at(&["result", "resultType"]) {
            Ok(Some(_)) => EraSign::Modern,
            _ => EraSign::Unclear,
        },
    }
}

fn era_of_refusal(status: u16) -> EraSign {
    match status {
        400..500 => EraSign::Legacy,
        _ => EraSign::Unclear,
    }
}
