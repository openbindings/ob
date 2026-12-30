//! The server role. The host reports requests, lost connections and the time. It performs the actions from
//! [`Server::next_action`] in their order. The application is told what arrived as [`Action::Incoming`] and answers
//! through the methods of [`Server`].
//!
//! A stream and the call it belongs to have one number, [`CallId`]. It outlives the HTTP exchange, because a
//! 2025-11-25 client can come back for its answer.
//!
//! **A call of 2026-07-28 can go on after its answer too:** the application asks the client with [`Server::ask_input`], the client gets the questions
//! as the result, and repeats the call with its answers. This is the same call with the same [`CallId`], so whoever serves it goes on where it was.
//! `requestState` leads back to it. **It is kept in the memory of this server**, so a client that comes back to another process is refused.
//! MCP says that a server SHOULD NOT need that. It follows from an application that waits for the answer in the midst of its work. One that
//! runs its tool again instead needs no memory: see `rounds`, and [`Config::application_states`].
use crate::{
    ACKNOWLEDGED, CLIENT_CAPABILITIES, Era, Millis, SUBSCRIPTION_ID,
    client::ExchangeId,
    fields::{self, Fields},
    json,
    message::{self, Id, Kind, Message, Unreadable},
    mirror::{self, Mark},
    sse,
};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    net::IpAddr,
};

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// All header fields. Bytes that are no text arrive as a character outside ASCII, which every check here refuses.
    pub fields: Fields,
    /// `None` when the body exceeds [`Config::max_body`]. The host need not read further than that.
    pub body: Option<Vec<u8>>,
    /// Who sent it, if the host checks credentials. A session belongs to one principal.
    pub principal: Option<String>,
    /// Where it came from: a network address without a port, or for IPv6 the first 64 bits as `2001:db8::/64`. It only says whose room is used when
    /// neither of the other two does. A loopback or private address tells no clients apart ([`Config::max_asking_each`]). Text that is no address
    /// does.
    pub from: Option<String>,
    /// Who the client is as far as room is concerned, if the host wants to say so ([`Config::max_asking_each`], [`Config::max_sessions_each`]). It
    /// counts before `principal` and `from`, and gives nobody access to anything. **Behind a proxy everybody without a principal comes from the
    /// same address.** If that is a private one, no client has a bound of its own until the host names them here. If it is a public one, all share
    /// the room of one client. A principal that stands for many people, such as a gateway with one token, is one client too. What a client can
    /// write itself must not become its name.
    pub client: Option<String>,
}
impl fmt::Debug for Request {
    /// Without the values of its fields. Some are credentials, and one is the id of the session.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = fields::Names(&self.fields);
        f.debug_struct("Request").field("method", &self.method).field("fields", &names).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallId(pub u64);

#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    /// The whole response.
    Reply {
        exchange: ExchangeId,
        status: u16,
        fields: Fields,
        body: Option<String>,
    },
    /// Status 200 and the fields of an event stream. The host sends each `Write` at once, without buffering.
    Open {
        exchange: ExchangeId,
        fields: Fields,
    },
    Write {
        exchange: ExchangeId,
        text: String,
    },
    /// Close the response, in order.
    End {
        exchange: ExchangeId,
    },
    /// Keep an event for a resumption. It must be kept before the next action is performed.
    Store {
        session: String,
        stream: CallId,
        number: u64,
        event: String,
    },
    /// Read the events after `after` and report them with [`Server::on_replay`].
    Replay {
        exchange: ExchangeId,
        session: String,
        stream: CallId,
        after: u64,
    },
    /// Nothing of this session can be resumed any more.
    Forget {
        session: String,
    },
    /// For the application.
    Incoming(Incoming),
}

impl fmt::Debug for Action {
    /// Without the ids of sessions and the values of the fields.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reply { exchange, status, fields, body } => {
                let mut shown = f.debug_struct("Reply");
                shown.field("exchange", exchange).field("status", status);
                shown.field("fields", &fields::Names(fields)).field("body", body).finish()
            }
            Self::Open { exchange, fields } => {
                f.debug_struct("Open").field("exchange", exchange).field("fields", &fields::Names(fields)).finish()
            }
            Self::Write { exchange, text } => {
                f.debug_struct("Write").field("exchange", exchange).field("text", text).finish()
            }
            Self::End { exchange } => f.debug_struct("End").field("exchange", exchange).finish(),
            Self::Store { stream, number, event, .. } => {
                let mut shown = f.debug_struct("Store");
                shown.field("stream", stream).field("number", number).field("event", event).finish_non_exhaustive()
            }
            Self::Replay { exchange, stream, after, .. } => {
                let mut shown = f.debug_struct("Replay");
                shown.field("exchange", exchange).field("stream", stream).field("after", after).finish_non_exhaustive()
            }
            Self::Forget { .. } => f.debug_struct("Forget").finish_non_exhaustive(),
            Self::Incoming(incoming) => f.debug_tuple("Incoming").field(incoming).finish(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Incoming {
    /// Answer it with [`Server::answer`]. `version` is the one that governs it. For `initialize` it is empty.
    Request {
        call: CallId,
        era: Era,
        version: String,
        session: Option<String>,
        message: Message,
    },
    Notification {
        version: String,
        session: Option<String>,
        message: Message,
    },
    /// The answer to a request made with [`Server::ask`] or [`Server::ask_session`].
    Response {
        session: String,
        /// The id of that request. An error need not name it when only this one is open.
        id: Id,
        message: Message,
    },
    /// An error without an id, and nobody can tell what it means, so nothing ends. `open`: how many requests to the client have no answer.
    /// It is given to a request only when that is the only one, and no answer of this server left as an event on a stream in this session. An empty
    /// result and the answer to `initialize` do not count.
    Unassigned {
        session: String,
        open: usize,
        message: Message,
    },
    /// Told once: this host cannot tell its clients apart, and at least two are there, or one that is there twice. **For those the bound for each
    /// client does not hold** ([`Config::max_asking_each`]), so one of them can take all the room.
    ClientsUnknown,
    /// A client was refused because of this setting: `max_sessions` or `max_sessions_each`. `client` is who it was, if there is a name.
    Limited {
        setting: &'static str,
        client: Option<String>,
    },
    /// The client repeated a call of 2026-07-28 with what it was asked for. **The call goes on and is not a new one.** `message` is the new request,
    /// for its progress token and its capabilities. The answers follow, each as [`Incoming::Answered`].
    Again {
        call: CallId,
        version: String,
        message: Message,
    },
    /// What became of a question under this key. `answer` is a JSON object, the bare result. `None`: there will be no answer.
    Answered {
        call: CallId,
        key: String,
        answer: Option<String>,
    },
    /// The client cancelled this call, or did not come back to it within [`Config::await_input_ms`]. Nothing more can be sent for it.
    Cancelled {
        call: CallId,
    },
    /// The session is over: the client ended it or left it alone for [`Config::session_idle_ms`], or the application ended it.
    SessionEnded {
        session: String,
    },
}

impl fmt::Debug for Incoming {
    /// Without the ids of sessions.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request { call, era, version, message, .. } => {
                let mut shown = f.debug_struct("Request");
                shown.field("call", call).field("era", era).field("version", version).field("message", message);
                shown.finish_non_exhaustive()
            }
            Self::Notification { version, message, .. } => {
                let mut shown = f.debug_struct("Notification");
                shown.field("version", version).field("message", message).finish_non_exhaustive()
            }
            Self::Response { id, message, .. } => {
                f.debug_struct("Response").field("id", id).field("message", message).finish_non_exhaustive()
            }
            Self::Unassigned { open, message, .. } => {
                f.debug_struct("Unassigned").field("open", open).field("message", message).finish_non_exhaustive()
            }
            Self::ClientsUnknown => f.write_str("ClientsUnknown"),
            Self::Limited { setting, client } => {
                f.debug_struct("Limited").field("setting", setting).field("client", client).finish()
            }
            Self::Again { call, version, message } => {
                let mut shown = f.debug_struct("Again");
                shown.field("call", call).field("version", version).field("message", message).finish()
            }
            Self::Answered { call, key, answer } => {
                let mut shown = f.debug_struct("Answered");
                shown.field("call", call).field("key", key).field("answer", answer).finish()
            }
            Self::Cancelled { call } => f.debug_struct("Cancelled").field("call", call).finish(),
            Self::SessionEnded { .. } => f.debug_struct("SessionEnded").finish_non_exhaustive(),
        }
    }
}

/// Why the application's message was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undeliverable {
    /// The call is answered, cancelled or unknown.
    Gone,
    /// The message is not of the kind that this method sends, or answers another request.
    WrongMessage,
    /// 2026-07-28 has no requests to clients.
    NoServerRequests,
    /// No stream can carry it: the client opened none, or left one that cannot be resumed.
    NoStream,
    /// The call is a listen, or it is none.
    WrongCall,
    /// The filter goes beyond what the client asked for, or was not acknowledged yet (2026-07-28, Subscriptions).
    NotAskedFor,
    /// A connection can be closed early only after an event with an id (2025-11-25, Sending Messages to the Server).
    NotResumable,
    /// The response has begun, so its status is fixed.
    Begun,
    /// More than [`Config::max_asking`] calls wait for answers of their clients.
    TooMany,
    /// More than [`Config::max_asking_each`] calls of this client do.
    TooManyOfClient,
}

/// The outcome of a call, as JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<'a> {
    Result(&'a str),
    Error(&'a str),
}

/// What the two sides of an exchange declared. Each is the exact JSON object, or `None` if there was none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub era: Era,
    /// Only under 2025-11-25.
    pub session: Option<String>,
    /// The `capabilities` of `initialize`, or those of the request being served.
    pub client: Option<String>,
    /// The `capabilities` in the answer to `initialize`.
    pub own: Option<String>,
}

/// An answer in the terms of HTTP, for a request whose sender has no or not enough authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// 401, or 403 for a scope that is missing.
    pub status: u16,
    /// Each one is the value of a `WWW-Authenticate` field.
    pub challenges: Vec<String>,
}
impl Refusal {
    pub fn fields(&self) -> Fields {
        self.challenges.iter().map(|challenge| ("WWW-Authenticate".to_owned(), challenge.clone())).collect()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Versions served with `initialize`, such as `2025-11-25`. Empty: that way of speaking is not served.
    pub legacy: Vec<String>,
    /// Versions served without it, such as `2026-07-28`.
    pub modern: Vec<String>,
    /// The `Origin` values that are valid, exactly as browsers send them. Any other one is refused.
    pub origins: Vec<String>,
    /// Give out session ids.
    pub sessions: bool,
    /// Offer the GET stream. Needs sessions.
    pub listen: bool,
    /// Let clients end their session with DELETE.
    pub client_may_end: bool,
    /// Give events ids and keep them. Needs sessions.
    pub resumable: bool,
    /// How long clients shall wait before they reconnect.
    pub retry_ms: Millis,
    /// Send a comment on a stream that was silent for so long. A call that is open for so long gets a stream.
    pub keepalive_ms: Option<Millis>,
    pub max_body: usize,
    /// How many sessions there may be, those of all clients together.
    pub max_sessions: usize,
    /// How many of these one client may have. [`Self::max_asking_each`] says who one client is.
    pub max_sessions_each: usize,
    /// End a session that had no request, no open connection and no open call for so long. `None`: never.
    pub session_idle_ms: Option<Millis>,
    /// How many finished streams of a session can still be resumed.
    pub keep_finished: usize,
    /// How long [`Server::ask_input`] waits for further questions, which then go out in the same result.
    pub gather_ms: Millis,
    /// How long a client may take to come back with the answers. A person may have to think. `None`: for ever, and every client that leaves
    /// then costs memory for good.
    pub await_input_ms: Option<Millis>,
    /// How many calls of 2026-07-28 may wait for answers at once, those of all clients together.
    pub max_asking: usize,
    /// How many of these one client may have, so that nobody takes the room of the others. One client is one [`Request::client`], without
    /// that one [`Request::principal`], and without both one [`Request::from`]. **Where only a loopback or private address is known, or nothing, this
    /// bound does not hold:** such an address is nearly always a proxy or this machine, and stands for everybody. Then only the bound for all
    /// counts, and the host hears [`Incoming::ClientsUnknown`].
    pub max_asking_each: usize,
    /// The application answers with `input_required` results and states of its own, such as those of `rounds`, and checks these itself **before
    /// it runs a tool**. For a tool that waits, it refuses a call that comes with such a state or with answers. A repeated call whose state this
    /// engine did not give out then reaches it as a new call. Otherwise it is refused, because the tool must not run again. A state
    /// that begins with [`OWN_STATE`] is always this engine's.
    pub application_states: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            legacy: vec!["2025-11-25".to_owned()],
            modern: vec!["2026-07-28".to_owned()],
            origins: Vec::new(),
            sessions: true,
            listen: true,
            client_may_end: true,
            resumable: false,
            retry_ms: 1000,
            keepalive_ms: Some(15_000),
            max_body: 4 << 20,
            max_sessions: 10_000,
            max_sessions_each: 1000,
            session_idle_ms: Some(3_600_000),
            keep_finished: 64,
            gather_ms: 20,
            await_input_ms: Some(3_600_000),
            max_asking: 10_000,
            max_asking_each: 100,
            application_states: false,
        }
    }
}

/// What the host adds to a request.
pub struct Host<'a> {
    pub now: Millis,
    /// A new session id. MCP asks for one that is globally unique and cryptographically secure. **Each call of 2026-07-28 that can ask its
    /// client takes one too, and another one for each further round**, for its `requestState`: whoever knows that can answer for the client.
    pub new_session: &'a mut dyn FnMut() -> String,
    /// The marks of a tool, from [`mirror::marks`]. `None` or empty when it has none.
    pub marks: &'a dyn Fn(&str) -> Option<Vec<Mark>>,
}

/// The part of a listen that is honored, or was asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub tools: bool,
    pub prompts: bool,
    pub resources: bool,
    pub uris: Vec<String>,
    /// Members that this code does not know, such as those of an extension: the name, and the value as JSON. They mean
    /// something only to the application, which says with [`Server::acknowledge`] which of them it honors.
    pub other: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Tools,
    Prompts,
    Resources,
    /// `uri` changed. It is `subscribed` or a part of it, which only the application can tell.
    Resource {
        uri: String,
        subscribed: String,
    },
}

#[derive(Debug)]
struct Call {
    id: Id,
    era: Era,
    initialize: bool,
    listen: Option<Listen>,
    /// Only for the requests of 2026-07-28 that can be answered with questions.
    asking: Option<Box<Asking>>,
}

/// What a call needs to ask its client.
#[derive(Debug)]
struct Asking {
    /// The state that goes out with the next questions. Nobody can guess it, also not from an earlier one.
    next_state: String,
    principal: Option<String>,
    /// Whose room this call uses.
    whose: Whose,
    method: String,
    /// The parameters of the first request, as JSON. A repetition has the same.
    params: String,
    /// The capabilities of the latest request, as JSON.
    declared: Option<String>,
    questions: Vec<Question>,
    /// When the questions go out.
    due: Option<Millis>,
    /// The client has the questions and is not back yet.
    away: Option<Away>,
}
impl Asking {
    fn is_busy(&self) -> bool {
        self.away.is_some() || !self.questions.is_empty()
    }
    fn is_done(&self) -> bool {
        self.away.as_ref().is_some_and(|away| away.outcome.is_some())
    }
    /// The moment at which something has to happen.
    fn deadline(&self) -> Option<Millis> {
        match &self.away {
            Some(away) => away.until,
            None => self.due,
        }
    }
}

/// One client, as far as room is concerned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Whose {
    Client(String),
    Principal(String),
    From(String),
    /// An address that says nothing about who it is.
    Inside(String),
    #[default]
    Nobody,
}
impl Whose {
    fn sent(request: &Request) -> Self {
        let client = request.client.clone().map(Self::Client);
        let principal = || request.principal.clone().map(Self::Principal);
        let from =
            || request.from.clone().map(|from| if is_inside(&from) { Self::Inside(from) } else { Self::From(from) });
        client.or_else(principal).or_else(from).unwrap_or_default()
    }
    /// Whether this one can be told from others, and so has a bound of its own.
    fn is_known(&self) -> bool {
        !matches!(self, Self::Inside(_) | Self::Nobody)
    }
    /// Whether the two may be the same client.
    fn is_one_with(&self, other: &Self) -> bool {
        if self.is_known() { self == other } else { !other.is_known() }
    }
    fn name(&self) -> Option<&str> {
        match self {
            Self::Client(name) | Self::Principal(name) | Self::From(name) | Self::Inside(name) => Some(name),
            Self::Nobody => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Away {
    /// What the client has to bring back.
    state: String,
    until: Option<Millis>,
    /// The outcome of the call as a member of a message, if the application is done already.
    outcome: Option<String>,
}

#[derive(Debug)]
struct Question {
    key: String,
    /// The entry of `inputRequests`, on one line.
    entry: String,
    sent: bool,
}

#[derive(Debug, Default)]
struct Listen {
    asked: Filter,
    honored: Option<Filter>,
}

#[derive(Debug)]
struct Stream {
    session: Option<String>,
    resumable: bool,
    /// The connection that carries it now.
    exchange: Option<ExchangeId>,
    /// The head of an event stream was sent.
    opened: bool,
    /// Number of the next event.
    next: u64,
    finished: bool,
    /// Opened by GET, for messages outside a call.
    standalone: bool,
    replay: Option<Waiting>,
    last_write: Millis,
}

/// Events that came up while the kept ones are being read.
#[derive(Debug)]
struct Waiting {
    exchange: ExchangeId,
    after: u64,
    events: Vec<(u64, String)>,
}

#[derive(Debug, Default)]
struct Session {
    /// The version that `initialize` settled, once it was answered.
    version: Option<String>,
    principal: Option<String>,
    whose: Whose,
    /// The capabilities of both sides, as JSON objects.
    client: Option<String>,
    own: Option<String>,
    /// `notifications/initialized` came.
    ready: bool,
    /// Requests of this server that the client has not answered, the oldest first.
    asked: Vec<Id>,
    /// Those that were withdrawn and never answered, at most [`MOST_WITHDRAWN`]. An error without an id can mean one of them too.
    withdrawn: Vec<Id>,
    /// An answer left as an event on a stream, and such an error can mean it as well. **Nothing that the client sends later takes this
    /// back:** over HTTP it travels on another stream, so it does not show what was read before.
    replied: bool,
    calls: BTreeMap<Id, CallId>,
    finished: VecDeque<CallId>,
    /// `None` when it was used just now by something that came without the time.
    last_use: Option<Millis>,
}

impl Session {
    /// Whether this request was open. It is not any more.
    fn settle(&mut self, id: &Id) -> bool {
        let place = self.asked.iter().position(|open| open == id);
        place.map(|place| self.asked.remove(place)).is_some()
    }
}

pub struct Server {
    config: Config,
    sessions: BTreeMap<String, Session>,
    calls: BTreeMap<CallId, Call>,
    /// The calls whose clients have questions, by the state that they have to bring back.
    states: BTreeMap<String, CallId>,
    streams: BTreeMap<CallId, Stream>,
    exchanges: BTreeMap<ExchangeId, CallId>,
    next: u64,
    actions: VecDeque<Action>,
    /// [`Incoming::ClientsUnknown`] was told.
    unknown: bool,
}

impl fmt::Debug for Server {
    /// How much there is, and no id of a session and no state of a call, since whoever has one can use it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Server");
        shown.field("sessions", &self.sessions.len()).field("calls", &self.calls.len());
        shown.field("streams", &self.streams.len()).finish_non_exhaustive()
    }
}

/// A refusal: status and JSON-RPC error.
struct No {
    status: u16,
    code: i64,
    text: String,
    data: Option<String>,
    id: Option<Id>,
}
impl No {
    fn new(status: u16, code: i64, text: impl Into<String>) -> Self {
        Self { status, code, text: text.into(), data: None, id: None }
    }
    fn to(mut self, id: &Id) -> Self {
        self.id = Some(id.clone());
        self
    }
    fn with(mut self, data: String) -> Self {
        self.data = Some(data);
        self
    }
    fn answer(&self) -> (Fields, String) {
        let body = message::error(self.id.as_ref(), self.code, &self.text, self.data.as_deref());
        (vec![(fields::CONTENT_TYPE.to_owned(), fields::JSON.to_owned())], body)
    }
}

const MOST_WITHDRAWN: usize = 64;

/// The beginning of every `requestState` that this engine gives out. A state that begins so and is not known any more is never taken for one of
/// the application.
pub const OWN_STATE: &str = "engine-round.";
/// One sentence for a state that is unknown, over or somebody else's, so that nobody learns which it is.
pub(crate) const NO_STATE: &str = "this requestState is not valid for this request";
pub(crate) const NO_ANSWERS: &str = "inputResponses needs the requestState that came with the questions";

const INVALID_REQUEST: i64 = -32600;
const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

impl Server {
    pub fn new(mut config: Config) -> Self {
        if !config.sessions {
            config.listen = false;
            config.resumable = false;
            config.client_may_end = false;
        }
        Self {
            config,
            sessions: BTreeMap::new(),
            calls: BTreeMap::new(),
            states: BTreeMap::new(),
            streams: BTreeMap::new(),
            exchanges: BTreeMap::new(),
            next: 1,
            actions: VecDeque::new(),
            unknown: false,
        }
    }

    pub fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    pub fn max_body(&self) -> usize {
        self.config.max_body
    }

    // ---- requests ----

    /// One HTTP request with its complete body. `exchange` is any number that the host has not used before.
    pub fn on_request(&mut self, host: Host<'_>, exchange: ExchangeId, request: &Request) {
        if let Err(no) = self.request(host, exchange, request) {
            let (mut fields, body) = no.answer();
            if no.status == 405 {
                fields.push(("Allow".to_owned(), self.allowed()));
            }
            self.actions.push_back(Action::Reply { exchange, status: no.status, fields, body: Some(body) });
        }
    }

    /// Status, fields and body for a request whose `Origin` is not valid. For a host that wants to know this before it asks who the
    /// sender is or reads the body. [`Server::on_request`] looks again, so a host that forgets this is safe as well.
    pub fn refuses(&self, fields: &Fields) -> Option<(u16, Fields, String)> {
        let no = self.origin(fields).err()?;
        let (fields, body) = no.answer();
        Some((no.status, fields, body))
    }

    /// A server whose settings name no origin serves no page of a browser.
    fn origin(&self, sent: &Fields) -> Result<(), No> {
        match fields::one(sent, "Origin") {
            Ok(None) => Ok(()),
            Ok(Some(origin)) if self.config.origins.iter().any(|valid| valid == origin) => Ok(()),
            _ => Err(No::new(403, INVALID_REQUEST, "this Origin is not allowed")),
        }
    }

    fn allowed(&self) -> String {
        let mut verbs = vec!["POST"];
        if !self.config.legacy.is_empty() && (self.config.listen || self.config.resumable) {
            verbs.push("GET");
        }
        if !self.config.legacy.is_empty() && self.config.client_may_end {
            verbs.push("DELETE");
        }
        verbs.join(", ")
    }

    fn request(&mut self, host: Host<'_>, exchange: ExchangeId, request: &Request) -> Result<(), No> {
        // Before anything else, whatever the host did.
        self.origin(&request.fields)?;
        let legacy = !self.config.legacy.is_empty();
        match request.method.as_str() {
            "POST" => self.post(host, exchange, request),
            "GET" if legacy && (self.config.listen || self.config.resumable) => self.get(host.now, exchange, request),
            "DELETE" if legacy && self.config.client_may_end => self.delete(host.now, exchange, request),
            _ => Err(No::new(405, INVALID_REQUEST, "this method is not allowed here")),
        }
    }

    fn post(&mut self, host: Host<'_>, exchange: ExchangeId, request: &Request) -> Result<(), No> {
        let sent = &request.fields;
        let too_large = || No::new(413, INVALID_REQUEST, "the message is too large");
        let body = request.body.as_ref().ok_or_else(too_large)?;
        if body.len() > self.config.max_body {
            return Err(too_large());
        }
        if fields::all(sent, fields::CONTENT_TYPE).any(|kind| fields::media_type(kind) != fields::JSON) {
            return Err(No::new(415, INVALID_REQUEST, "Content-Type must be application/json"));
        }
        let message = std::str::from_utf8(body).map_err(|_| Unreadable::NotJson).and_then(Message::parse).map_err(
            |why| match why {
                Unreadable::NotJson => No::new(400, -32700, "the body is no JSON"),
                Unreadable::Batch => No::new(400, INVALID_REQUEST, "the body must be a single message"),
                Unreadable::NotRpc => No::new(400, INVALID_REQUEST, "the body is no JSON-RPC message"),
                Unreadable::BadId => No::new(400, INVALID_REQUEST, "an id must be a string or an integer"),
            },
        )?;
        if !fields::accepts(sent, fields::JSON) || !fields::accepts(sent, fields::EVENTS) {
            return Err(No::new(406, INVALID_REQUEST, "Accept must list application/json and text/event-stream"));
        }
        let ambiguous = |_: Unreadable| No::new(400, INVALID_REQUEST, "the body repeats a member name");
        let stated = message.stated_version().map_err(ambiguous)?;
        let named = fields::one(sent, fields::VERSION).ok().flatten();
        // `initialize` is of the older revisions, whatever else it carries.
        let initialize = matches!(&message.kind, Kind::Request { method, .. } if method == "initialize");
        let is_modern = !self.config.modern.is_empty()
            && (stated.is_some() || named.is_some_and(|named| self.config.modern.iter().any(|v| v == named)));
        let legacy = !self.config.legacy.is_empty() && (initialize || !is_modern);
        if legacy {
            self.legacy_post(host, exchange, request, message)
        } else {
            self.modern_post(host, exchange, request, message, stated)
        }
    }

    // ---- 2026-07-28 ----

    fn modern_post(
        &mut self,
        host: Host<'_>,
        exchange: ExchangeId,
        request: &Request,
        message: Message,
        stated: Option<String>,
    ) -> Result<(), No> {
        let sent = &request.fields;
        let (id, method) = match &message.kind {
            Kind::Request { id, method } => (id.clone(), method.clone()),
            Kind::Notification { method } => {
                // The revision defines no client notification over HTTP and leaves the fields of one open. A cancel by
                // notification is not expected and has no effect (2026-07-28, Cancellation).
                self.accepted(exchange);
                if method != "notifications/cancelled" {
                    let version = stated.unwrap_or_default();
                    self.incoming(Incoming::Notification { version, session: None, message });
                }
                return Ok(());
            }
            Kind::Success { .. } | Kind::Error { .. } => {
                return Err(No::new(400, INVALID_REQUEST, "clients send no responses"));
            }
        };
        // A client can go on with any of them.
        let versions = json_list(&[&self.config.modern[..], &self.config.legacy[..]].concat());
        // Before anything in the body is believed (2026-07-28, Server Validation).
        if let Err(why) = mirror::check_standard(&message, sent) {
            let no = No::new(400, HEADER_MISMATCH, format!("header mismatch: {why}")).to(&id);
            // An older client learns here what is served.
            return Err(if method == "initialize" { no.with(format!(r#"{{"supported":{versions}}}"#)) } else { no });
        }
        // Each request has to state both.
        let capabilities = message.at(&["params", "_meta", CLIENT_CAPABILITIES]).ok().flatten();
        let has_capabilities = capabilities.is_some_and(|value| value.starts_with('{'));
        let Some(version) = stated.filter(|_| has_capabilities) else {
            return Err(No::new(400, INVALID_PARAMS, "_meta lacks the protocol version or the capabilities").to(&id));
        };
        // The answer names what is served, so that the client can choose.
        if !self.config.modern.contains(&version) {
            let data = format!(r#"{{"supported":{versions},"requested":{}}}"#, json::quote(&version));
            return Err(No::new(400, UNSUPPORTED_VERSION, "unsupported protocol version").to(&id).with(data));
        }
        // The fields that repeat arguments have to agree with them (2026-07-28, Server Validation).
        if method == "tools/call" {
            let ambiguous = |_: Unreadable| No::new(400, INVALID_REQUEST, "the body repeats a member name").to(&id);
            let arguments = message.at(&["params", "arguments"]).map_err(ambiguous)?;
            let tool = message.string_at(&["params", "name"]).map_err(ambiguous)?;
            let marks = tool.and_then(|tool| (host.marks)(&tool)).unwrap_or_default();
            mirror::check_parameters(&marks, arguments, sent)
                .map_err(|why| No::new(400, HEADER_MISMATCH, format!("header mismatch: {why}")).to(&id))?;
        }
        let mut asking = None;
        if INTERACTIVE.contains(&method.as_str()) {
            let params = |name: &str| message.at(&["params", name]).ok().flatten();
            let state = params("requestState");
            if state.is_some() || params("inputResponses").is_some() {
                let text = state.and_then(json::string);
                let known = text.as_ref().and_then(|state| self.states.get(state).copied());
                if let Some(call) = known {
                    let sender = &request.principal;
                    return self.again(host, exchange, call, sender, id, method, version, message);
                }
                let own = text.is_some_and(|state| state.starts_with(OWN_STATE));
                if own || !self.config.application_states {
                    // The page names neither code nor status, so they are those of other errors in parameters.
                    let why = if state.is_some() { NO_STATE } else { NO_ANSWERS };
                    return Err(No::new(200, INVALID_PARAMS, why).to(&id));
                }
            }
            let text = |path: &[&str]| message.at(path).ok().flatten().map(str::to_owned);
            asking = Some(Box::new(Asking {
                next_state: own_state(host.new_session),
                principal: request.principal.clone(),
                whose: Whose::sent(request),
                method: method.clone(),
                params: text(&["params"]).unwrap_or_default(),
                declared: text(&["params", "_meta", CLIENT_CAPABILITIES]),
                questions: Vec::new(),
                due: None,
                away: None,
            }));
        }
        let listen = if method == "subscriptions/listen" {
            let asked = read_filter(&message).ok_or_else(|| {
                // The page gives no status for this one, so it is that of other errors in parameters.
                No::new(200, INVALID_PARAMS, "params.notifications is no filter").to(&id)
            })?;
            Some(Listen { asked, honored: None })
        } else {
            None
        };
        let call = self.begin(host.now, exchange, None, false);
        self.calls.insert(call, Call { id, era: Era::Modern, initialize: false, listen, asking });
        self.incoming(Incoming::Request { call, era: Era::Modern, version, session: None, message });
        Ok(())
    }

    /// The client is back with answers. **Nothing of the call changes before everything was checked**, so that a wrong attempt, which anybody can
    /// make who has seen the state, spoils nothing.
    #[allow(clippy::too_many_arguments)]
    fn again(
        &mut self,
        host: Host<'_>,
        exchange: ExchangeId,
        call: CallId,
        sender: &Option<String>,
        id: Id,
        method: String,
        version: String,
        message: Message,
    ) -> Result<(), No> {
        let now = host.now;
        let refused = |why: &str| No::new(200, INVALID_PARAMS, why).to(&id);
        let gone = || refused(NO_STATE);
        let state = self.calls.get_mut(&call).ok_or_else(gone)?;
        let asking = state.asking.as_mut().ok_or_else(gone)?;
        let params = message.at(&["params"]).ok().flatten().unwrap_or_default();
        if asking.principal != *sender || asking.method != method || !repeats(&asking.params, params) {
            return Err(gone());
        }
        let unreadable = || refused("inputResponses is no object of results");
        let given: BTreeMap<String, String> =
            match message.at(&["params", "inputResponses"]).map_err(|_| unreadable())? {
                Some(text) => json::object(text).ok().flatten().ok_or_else(unreadable)?.members().map(owned).collect(),
                None => BTreeMap::new(),
            };
        let is_wrong = |question: &Question| {
            question.sent && given.get(&question.key).is_some_and(|answer| !matches!(json::object(answer), Ok(Some(_))))
        };
        if asking.questions.iter().any(is_wrong) {
            return Err(unreadable());
        }
        // Once. MCP does not say so, but the tool goes on with these answers and cannot take others.
        let Some(away) = asking.away.take() else { return Err(gone()) };
        self.states.remove(&away.state);
        asking.next_state = own_state(host.new_session);
        state.id = id;
        let declared = message.at(&["params", "_meta", CLIENT_CAPABILITIES]).ok().flatten().unwrap_or_default();
        let changed = !json::same(asking.declared.as_deref().unwrap_or_default(), declared);
        asking.declared = Some(declared.to_owned());
        let mut answers = Vec::new();
        asking.questions.retain_mut(|question| {
            let answer = given.get(&question.key).filter(|_| question.sent);
            // What is asked anew was asked under the capabilities of the request before.
            let over = answer.is_some() || changed;
            if over {
                answers.push((std::mem::take(&mut question.key), answer.cloned()));
            }
            question.sent = false;
            !over
        });
        asking.due = (!asking.questions.is_empty()).then(|| now.saturating_add(self.config.gather_ms));
        self.attach(now, exchange, call);
        if let Some(outcome) = away.outcome {
            let _ = self.settle_call(now, call, &outcome);
            return Ok(());
        }
        self.incoming(Incoming::Again { call, version, message });
        for (key, answer) in answers {
            self.incoming(Incoming::Answered { call, key, answer });
        }
        Ok(())
    }

    // ---- 2025-11-25 ----

    /// The session that a request names, checked. `None` when this server gives out no ids.
    fn session_of(&mut self, now: Millis, request: &Request) -> Result<Option<String>, No> {
        if !self.config.sessions {
            return Ok(None);
        }
        let named = fields::one(&request.fields, fields::SESSION)
            .map_err(|fields::Repeated| No::new(400, INVALID_REQUEST, "MCP-Session-Id is repeated"))?
            .ok_or_else(|| No::new(400, INVALID_REQUEST, "MCP-Session-Id is missing"))?;
        match self.sessions.get_mut(named) {
            Some(session) if session.principal == request.principal => {
                session.last_use = Some(now);
                Ok(Some(named.to_owned()))
            }
            _ => Err(No::new(404, INVALID_REQUEST, "there is no such session")),
        }
    }

    /// The version that governs a request after `initialize` (2025-11-25, Protocol Version Header).
    fn version_of(&self, request: &Request, session: Option<&str>) -> Result<String, No> {
        let unsupported = || No::new(400, INVALID_REQUEST, "this MCP-Protocol-Version is not supported");
        let settled = session.and_then(|session| self.sessions.get(session)?.version.clone());
        let named = fields::one(&request.fields, fields::VERSION).map_err(|fields::Repeated| unsupported())?;
        match (named, settled) {
            (Some(named), _) if !self.config.legacy.iter().any(|version| version == named) => Err(unsupported()),
            (_, Some(settled)) => Ok(settled),
            (Some(named), None) => Ok(named.to_owned()),
            (None, None) => Ok("2025-03-26".to_owned()),
        }
    }

    fn legacy_post(
        &mut self,
        host: Host<'_>,
        exchange: ExchangeId,
        request: &Request,
        message: Message,
    ) -> Result<(), No> {
        if let Kind::Request { id, method } = &message.kind
            && method == "initialize"
        {
            let id = id.clone();
            return self.initialize(host, exchange, request, message, id);
        }
        let refer = |no: No| match &message.kind {
            Kind::Request { id, .. } => no.to(id),
            _ => no,
        };
        let session = self.session_of(host.now, request).map_err(refer)?;
        let version = self.version_of(request, session.as_deref()).map_err(refer)?;
        match message.kind.clone() {
            Kind::Request { id, .. } => {
                if let Some(session) = session.as_ref().and_then(|name| self.sessions.get(name))
                    && session.calls.contains_key(&id)
                {
                    return Err(No::new(400, INVALID_REQUEST, "a request with this id is still open").to(&id));
                }
                let call = self.begin(host.now, exchange, session.clone(), self.config.resumable);
                let state = Call { id: id.clone(), era: Era::Legacy, initialize: false, listen: None, asking: None };
                self.calls.insert(call, state);
                if let Some(session) = session.as_ref().and_then(|name| self.sessions.get_mut(name)) {
                    session.calls.insert(id, call);
                }
                // A stream that can be resumed begins at once, so that its first id is known early.
                if self.config.resumable {
                    self.ensure_open(host.now, call);
                }
                self.incoming(Incoming::Request { call, era: Era::Legacy, version, session, message });
            }
            Kind::Notification { method } if method == "notifications/cancelled" => {
                self.accepted(exchange);
                let named = message.id_at(&["params", "requestId"]);
                let state = session.as_ref().and_then(|name| self.sessions.get(name));
                let call = named.and_then(|id| state?.calls.get(&id).copied());
                // Unknown and finished requests are ignored, and `initialize` cannot be cancelled.
                if let Some(call) = call.filter(|call| self.calls.get(call).is_some_and(|call| !call.initialize)) {
                    self.finish(Some(host.now), call);
                    self.incoming(Incoming::Cancelled { call });
                }
            }
            Kind::Notification { method } => {
                self.accepted(exchange);
                if let Some(session) = session.as_ref().and_then(|name| self.sessions.get_mut(name)) {
                    session.ready |= method == "notifications/initialized" && session.version.is_some();
                }
                self.incoming(Incoming::Notification { version, session, message });
            }
            Kind::Success { id } | Kind::Error { id: Some(id), .. } => {
                let Some(name) = session else {
                    return Err(No::new(400, INVALID_REQUEST, "this server asked nothing"));
                };
                self.accepted(exchange);
                // An answer that nobody waits for may be a late one. It is accepted and goes no further.
                let Some(state) = self.sessions.get_mut(&name) else { return Ok(()) };
                state.withdrawn.retain(|other| *other != id);
                if state.settle(&id) {
                    self.incoming(Incoming::Response { session: name, id, message });
                }
            }
            // The client could not read the id. A person can take long for one question while another one fails at once, so no
            // order tells which one it means.
            Kind::Error { id: None, .. } => {
                let refused = No::new(400, INVALID_REQUEST, "a response must name its request");
                let Some(name) = session else { return Err(refused) };
                let Some(state) = self.sessions.get_mut(&name) else { return Err(refused) };
                let open = state.asked.len() + state.withdrawn.len();
                if open != 1 || state.replied {
                    self.incoming(Incoming::Unassigned { session: name, open, message });
                    return Err(refused);
                }
                state.withdrawn.clear();
                let only = state.asked.pop();
                self.accepted(exchange);
                // Otherwise it was about a question that nobody waits for any more.
                if let Some(id) = only {
                    self.incoming(Incoming::Response { session: name, id, message });
                }
            }
        }
        Ok(())
    }

    fn initialize(
        &mut self,
        host: Host<'_>,
        exchange: ExchangeId,
        request: &Request,
        message: Message,
        id: Id,
    ) -> Result<(), No> {
        if self.config.sessions && fields::all(&request.fields, fields::SESSION).next().is_some() {
            self.session_of(host.now, request).map_err(|no| no.to(&id))?;
            return Err(No::new(400, INVALID_REQUEST, "this session is initialized already").to(&id));
        }
        let mut session = None;
        if self.config.sessions {
            // The bound for each client comes first, so that one client that is known cannot take the room of the others.
            let whose = Whose::sent(request);
            let theirs = self.sessions.values().filter(|session| whose.is_one_with(&session.whose)).count();
            self.tell_unknown(&whose, theirs);
            let full = if whose.is_known() && theirs >= self.config.max_sessions_each {
                Some((429, "max_sessions_each", "too many sessions of this client"))
            } else {
                let all = self.sessions.len() >= self.config.max_sessions;
                all.then_some((503, "max_sessions", "too many sessions"))
            };
            if let Some((status, setting, text)) = full {
                self.incoming(Incoming::Limited { setting, client: whose.name().map(str::to_owned) });
                return Err(No::new(status, -32603, text).to(&id));
            }
            let name = (host.new_session)();
            if !fields::is_session_id(&name) || self.sessions.contains_key(&name) {
                return Err(No::new(500, -32603, "no session could be made").to(&id));
            }
            let principal = request.principal.clone();
            let client = capabilities(&message, "params");
            let mut state = Session { principal, whose, client, last_use: Some(host.now), ..Session::default() };
            // The call is found by its id, so that a second request cannot use it meanwhile.
            state.calls.insert(id.clone(), CallId(self.next));
            self.sessions.insert(name.clone(), state);
            session = Some(name);
        }
        let call = self.begin(host.now, exchange, session.clone(), self.config.resumable);
        self.calls.insert(call, Call { id, era: Era::Legacy, initialize: true, listen: None, asking: None });
        if self.config.resumable {
            self.ensure_open(host.now, call);
        }
        self.incoming(Incoming::Request { call, era: Era::Legacy, version: String::new(), session, message });
        Ok(())
    }

    fn get(&mut self, now: Millis, exchange: ExchangeId, request: &Request) -> Result<(), No> {
        let sent = &request.fields;
        if !fields::accepts(sent, fields::EVENTS) {
            return Err(No::new(406, INVALID_REQUEST, "Accept must list text/event-stream"));
        }
        let session = self.session_of(now, request)?;
        self.version_of(request, session.as_deref())?;
        // GET is served only with sessions, see `Server::new`.
        let Some(session) = session else {
            return Err(No::new(405, INVALID_REQUEST, "this method is not allowed here"));
        };
        let last = fields::one(sent, fields::LAST_EVENT_ID)
            .map_err(|fields::Repeated| No::new(400, INVALID_REQUEST, "Last-Event-ID is repeated"))?;
        if let Some(last) = last.filter(|last| !last.is_empty()) {
            return self.resume(exchange, session, last);
        }
        if !self.config.listen {
            return Err(No::new(405, INVALID_REQUEST, "this server offers no stream here"));
        }
        self.retire_streams(now, &session);
        let stream = self.begin(now, exchange, Some(session), self.config.resumable);
        if let Some(stream) = self.streams.get_mut(&stream) {
            stream.standalone = true;
        }
        self.ensure_open(now, stream);
        Ok(())
    }

    /// The client has begun anew, so nothing new goes to the GET streams that it left. They can still be read again,
    /// as far as finished streams are kept.
    fn retire_streams(&mut self, now: Millis, session: &str) {
        let left = self.streams.iter().filter(|(_, stream)| {
            let open = stream.standalone && !stream.finished && stream.session.as_deref() == Some(session);
            open && stream.exchange.is_none() && stream.replay.is_none()
        });
        let left: Vec<CallId> = left.map(|(id, _)| *id).collect();
        for id in left {
            self.finish(Some(now), id);
        }
    }

    /// An id is `{stream}-{number}`.
    fn resume(&mut self, exchange: ExchangeId, session: String, last: &str) -> Result<(), No> {
        // An open and silent stream would let the client wait for an answer that never comes.
        let unknown = || No::new(400, INVALID_REQUEST, "this event cannot be resumed from");
        let (stream, number) = last.split_once('-').ok_or_else(unknown)?;
        let id = CallId(stream.parse().map_err(|_| unknown())?);
        let after: u64 = number.parse().map_err(|_| unknown())?;
        let stream = self.streams.get_mut(&id).ok_or_else(unknown)?;
        if stream.session.as_deref() != Some(session.as_str()) || !stream.resumable || after >= stream.next {
            return Err(unknown());
        }
        // The client is back before its old connection was seen to end.
        let old = stream.exchange.take();
        let waiting = stream.replay.replace(Waiting { exchange, after, events: Vec::new() });
        if let Some(old) = old {
            self.exchanges.remove(&old);
            self.actions.push_back(Action::End { exchange: old });
        }
        if let Some(waiting) = waiting {
            self.refuse_replay(waiting.exchange);
        }
        self.exchanges.insert(exchange, id);
        self.actions.push_back(Action::Replay { exchange, session, stream: id, after });
        Ok(())
    }

    fn refuse_replay(&mut self, exchange: ExchangeId) {
        self.exchanges.remove(&exchange);
        let body = message::error(None, INVALID_REQUEST, "this event cannot be resumed from", None);
        let fields = vec![(fields::CONTENT_TYPE.to_owned(), fields::JSON.to_owned())];
        self.actions.push_back(Action::Reply { exchange, status: 400, fields, body: Some(body) });
    }

    /// The kept events after the asked number, in order, or `None` when one of them is no longer there.
    pub fn on_replay(&mut self, now: Millis, exchange: ExchangeId, events: Option<Vec<(u64, String)>>) {
        let Some(id) = self.exchanges.get(&exchange).copied() else { return };
        let Some(stream) = self.streams.get_mut(&id) else { return };
        if stream.replay.as_ref().is_none_or(|waiting| waiting.exchange != exchange) {
            return;
        }
        let Some(waiting) = stream.replay.take() else { return };
        let Some(mut events) = events else { return self.refuse_replay(exchange) };
        // Events that came up meanwhile may be among the kept ones already.
        let kept = events.iter().map(|(number, _)| *number).max().unwrap_or(waiting.after);
        events.extend(waiting.events.into_iter().filter(|(number, _)| *number > kept));
        events.retain(|(number, _)| *number > waiting.after);
        stream.last_write = now;
        stream.exchange = Some(exchange);
        let finished = stream.finished;
        self.actions.push_back(Action::Open { exchange, fields: stream_fields() });
        for (_, text) in events {
            self.actions.push_back(Action::Write { exchange, text });
        }
        if finished {
            self.end_exchange(id);
        }
    }

    fn delete(&mut self, now: Millis, exchange: ExchangeId, request: &Request) -> Result<(), No> {
        let session = self.session_of(now, request)?;
        self.version_of(request, session.as_deref())?;
        if let Some(session) = session {
            self.end_session(&session);
        }
        self.actions.push_back(Action::Reply { exchange, status: 204, fields: Fields::new(), body: None });
        Ok(())
    }

    /// End a session. Its streams end, its calls are gone, and requests that name it get 404. The application hears of it as of any other end.
    pub fn end_session(&mut self, session: &str) {
        if self.sessions.remove(session).is_none() {
            return;
        }
        let streams: Vec<CallId> = self
            .streams
            .iter()
            .filter(|(_, stream)| stream.session.as_deref() == Some(session))
            .map(|(id, _)| *id)
            .collect();
        for id in streams {
            self.calls.remove(&id);
            self.close_response(id);
            if let Some(waiting) = self.streams.remove(&id).and_then(|stream| stream.replay) {
                self.refuse_replay(waiting.exchange);
            }
        }
        if self.config.resumable {
            self.actions.push_back(Action::Forget { session: session.to_owned() });
        }
        self.incoming(Incoming::SessionEnded { session: session.to_owned() });
    }

    // ---- lost connections ----

    /// The connection of an exchange ended before its response did.
    pub fn on_gone(&mut self, exchange: ExchangeId) {
        let Some(id) = self.exchanges.remove(&exchange) else { return };
        let Some(stream) = self.streams.get_mut(&id) else { return };
        if let Some(session) = stream.session.as_ref().and_then(|name| self.sessions.get_mut(name)) {
            session.last_use = None;
        }
        if stream.replay.as_ref().is_some_and(|waiting| waiting.exchange == exchange) {
            stream.replay = None;
            return;
        }
        stream.exchange = None;
        let resumable = stream.resumable;
        match self.calls.get(&id).map(|call| call.era) {
            // Under 2026-07-28 a closed connection cancels the request (Cancellation).
            Some(Era::Modern) => {
                self.calls.remove(&id);
                self.streams.remove(&id);
                self.incoming(Incoming::Cancelled { call: id });
            }
            // Not a cancellation. The work goes on.
            Some(Era::Legacy) => {}
            None if resumable => {}
            None => {
                self.streams.remove(&id);
            }
        }
    }

    // ---- the application's side ----

    /// The outcome of a call under whatever id its latest request has, which a repeated one changes. See [`Server::answer`].
    pub fn conclude(&mut self, now: Millis, call: CallId, outcome: Outcome<'_>) -> Result<(), Undeliverable> {
        let member = match outcome {
            Outcome::Result(result) => format!(r#""result":{result}"#),
            Outcome::Error(error) => format!(r#""error":{error}"#),
        };
        self.settle_call(now, call, &member)
    }

    fn settle_call(&mut self, now: Millis, call: CallId, member: &str) -> Result<(), Undeliverable> {
        let id = self.calls.get(&call).ok_or(Undeliverable::Gone)?.id.json();
        self.answer(now, call, &format!(r#"{{"jsonrpc":"2.0","id":{id},{member}}}"#))
    }

    /// The response to a request. It ends the call, also when it reaches nobody ([`Undeliverable::NoStream`]). While the client is away with
    /// questions, it is kept for the moment when the client is back.
    pub fn answer(&mut self, now: Millis, call: CallId, text: &str) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        if state.listen.is_some() {
            // A listen may be refused, but its successful end is `end_listen`.
            let refused = matches!(Message::parse(text), Ok(Message { kind: Kind::Error { .. }, .. }));
            if !refused || state.listen.as_ref().is_some_and(|listen| listen.honored.is_some()) {
                return Err(Undeliverable::WrongCall);
            }
        }
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        let code = match &message.kind {
            Kind::Success { id } if *id == state.id => None,
            Kind::Error { id: Some(id), code } if *id == state.id => Some(code.unwrap_or_default()),
            _ => return Err(Undeliverable::WrongMessage),
        };
        let (era, initialize) = (state.era, state.initialize);
        self.withdraw_all(call)?;
        if let Some(away) = self.calls.get_mut(&call).and_then(|state| state.asking.as_mut()?.away.as_mut()) {
            let name = if code.is_some() { "error" } else { "result" };
            let value = message.at(&[name]).ok().flatten().unwrap_or("{}");
            away.outcome = Some(format!(r#""{name}":{value}"#));
            return Ok(());
        }
        let stream = self.streams.get(&call);
        let session = stream.and_then(|stream| stream.session.clone());
        // The work is done, but nobody can learn of it. A client that never saw its session has none.
        if stream.is_none_or(|stream| stream.exchange.is_none() && !stream.resumable) {
            match session {
                Some(session) if initialize => self.end_session(&session),
                _ => self.finish(Some(now), call),
            }
            return Err(Undeliverable::NoStream);
        }
        if initialize {
            let version = message.string_at(&["result", "protocolVersion"]).ok().flatten();
            if let Some(state) = session.as_ref().and_then(|name| self.sessions.get_mut(name)) {
                state.version = version.clone();
                state.own = capabilities(&message, "result");
            }
            // Without an InitializeResult there is no session.
            if version.is_none() {
                self.write_answer(now, call, &message, code, era, None);
                if let Some(session) = session {
                    self.end_session(&session);
                }
                return Ok(());
            }
        }
        self.write_answer(now, call, &message, code, era, if initialize { session } else { None });
        Ok(())
    }

    fn write_answer(
        &mut self,
        now: Millis,
        call: CallId,
        message: &Message,
        code: Option<i64>,
        era: Era,
        minted: Option<String>,
    ) {
        let Some(stream) = self.streams.get(&call) else { return };
        match (stream.opened, stream.exchange) {
            (false, Some(exchange)) => {
                let status = match (era, code) {
                    (Era::Modern, Some(-32601)) => 404,
                    (Era::Modern, Some(-32022..=-32020)) => 400,
                    _ => 200,
                };
                let mut fields = vec![(fields::CONTENT_TYPE.to_owned(), fields::JSON.to_owned())];
                fields.extend(minted.map(|session| (fields::SESSION.to_owned(), session)));
                self.exchanges.remove(&exchange);
                if let Some(stream) = self.streams.get_mut(&call) {
                    stream.exchange = None;
                }
                self.actions.push_back(Action::Reply { exchange, status, fields, body: Some(message.line()) });
            }
            _ => {
                // Beside questions on a stream a client may not know which of the two it cannot read. A whole response is that of its own request.
                // Whoever says `notifications/initialized` has read the answer to `initialize`.
                let counts = !is_empty(message) && self.calls.get(&call).is_some_and(|call| !call.initialize);
                let session = stream.session.as_ref().and_then(|name| self.sessions.get_mut(name));
                if let Some(session) = session.filter(|_| counts) {
                    session.replied = true;
                }
                self.emit(now, call, &message.line());
            }
        }
        self.finish(Some(now), call);
    }

    /// Refuse a request for want of authorization, in place of an answer. A resumable 2025-11-25 stream begins
    /// before the application sees the call, so there the host has to decide earlier, as the native one can.
    pub fn refuse(&mut self, call: CallId, refusal: &Refusal) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        let initialize = state.initialize;
        let stream = self.streams.get_mut(&call).ok_or(Undeliverable::Gone)?;
        if stream.opened {
            return Err(Undeliverable::Begun);
        }
        let session = stream.session.clone();
        let exchange = stream.exchange.take();
        if let Some(exchange) = exchange {
            self.exchanges.remove(&exchange);
            let (status, fields) = (refusal.status, refusal.fields());
            self.actions.push_back(Action::Reply { exchange, status, fields, body: None });
        }
        match session {
            Some(session) if initialize => self.end_session(&session),
            _ => self.finish(None, call),
        }
        exchange.map(|_| ()).ok_or(Undeliverable::NoStream)
    }

    /// A notification that belongs to a call, such as progress. It opens an event stream.
    pub fn notify(&mut self, now: Millis, call: CallId, text: &str) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        if state.listen.is_some() {
            return Err(Undeliverable::WrongCall);
        }
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        let own = match &message.kind {
            Kind::Notification { method } => {
                state.era == Era::Modern && matches!(method.as_str(), "notifications/cancelled" | ACKNOWLEDGED)
            }
            _ => true,
        };
        if own {
            return Err(Undeliverable::WrongMessage);
        }
        if state.asking.as_ref().is_some_and(|asking| asking.away.is_some()) {
            return Err(Undeliverable::NoStream);
        }
        if let Some(session) = self.streams.get(&call).and_then(|stream| stream.session.clone()) {
            self.withdraws(&session, &message);
        }
        self.carry(now, call, &message)
    }

    /// After `notifications/cancelled` the answer to that request goes no further, whether the client gets to know it or not.
    fn withdraws(&mut self, session: &str, message: &Message) {
        if message.method() == Some("notifications/cancelled") {
            let id = message.id_at(&["params", "requestId"]);
            if let Some((session, id)) = self.sessions.get_mut(session).zip(id) {
                // One that was answered already is not open.
                if session.settle(&id) && session.withdrawn.len() < MOST_WITHDRAWN {
                    session.withdrawn.push(id);
                }
            }
        }
    }

    // ---- questions within a call of 2026-07-28 ----

    /// Ask the client within a `tools/call`, `prompts/get` or `resources/read` of 2026-07-28, under a key of the application's choice. `params` is
    /// a JSON object. The answer comes as [`Incoming::Answered`]. Whether the client declared that it answers this is for the caller to check
    /// ([`Server::declared`]).
    pub fn ask_input(
        &mut self,
        now: Millis,
        call: CallId,
        key: &str,
        method: &str,
        params: &str,
    ) -> Result<(), Undeliverable> {
        let own = self.calls.get(&call).and_then(|call| call.asking.as_ref());
        let (mut all, mut theirs) = (0, 0);
        let whose = own.map(|own| own.whose.clone()).unwrap_or_default();
        // Whoever has room already needs no more of it.
        if own.is_some_and(|own| !own.is_busy()) {
            let asking = self.calls.values().filter_map(|call| call.asking.as_ref());
            for other in asking.filter(|asking| asking.is_busy()) {
                all += 1;
                theirs += usize::from(whose.is_one_with(&other.whose));
            }
        }
        self.tell_unknown(&whose, theirs);
        let full = if whose.is_known() && theirs >= self.config.max_asking_each {
            Some(Undeliverable::TooManyOfClient)
        } else {
            (all >= self.config.max_asking).then_some(Undeliverable::TooMany)
        };
        let state = self.calls.get_mut(&call).ok_or(Undeliverable::Gone)?;
        let asking = state.asking.as_mut().ok_or(Undeliverable::WrongCall)?;
        if asking.is_done() {
            return Err(Undeliverable::Gone);
        }
        let taken = asking.questions.iter().any(|question| question.key == key);
        if taken || !matches!(json::object(params), Ok(Some(_))) {
            return Err(Undeliverable::WrongMessage);
        }
        if let Some(full) = full {
            return Err(full);
        }
        let entry = format!(r#"{{"method":{},"params":{params}}}"#, json::quote(method)).replace(['\r', '\n'], " ");
        asking.questions.push(Question { key: key.to_owned(), entry, sent: false });
        if asking.away.is_none() {
            asking.due.get_or_insert(now.saturating_add(self.config.gather_ms));
        }
        Ok(())
    }

    /// `theirs`: how many others are there that may be the same client.
    fn tell_unknown(&mut self, whose: &Whose, theirs: usize) {
        if !whose.is_known() && theirs > 0 && !std::mem::replace(&mut self.unknown, true) {
            self.incoming(Incoming::ClientsUnknown);
        }
    }

    /// Which way of speaking this call uses. `None` when it is over.
    pub fn era(&self, call: CallId) -> Option<Era> {
        self.calls.get(&call).map(|call| call.era)
    }

    /// Whose room a call of 2026-07-28 uses: the client that the host named, the principal, or else where it came from.
    pub fn asks_for(&self, call: CallId) -> Option<&str> {
        self.calls.get(&call)?.asking.as_ref()?.whose.name()
    }

    /// Who sent a call of 2026-07-28 that can be answered with questions, if the host checked that.
    pub fn principal(&self, call: CallId) -> Option<&str> {
        self.calls.get(&call)?.asking.as_ref()?.principal.as_deref()
    }

    /// Whether a repeated call with a state of the application reaches it ([`Config::application_states`]).
    pub fn passes_states(&self) -> bool {
        self.config.application_states
    }

    /// Nobody waits for the answer under this key any more. It is not asked, or its answer goes nowhere.
    pub fn withdraw_input(&mut self, call: CallId, key: &str) {
        let Some(asking) = self.calls.get_mut(&call).and_then(|call| call.asking.as_mut()) else { return };
        asking.questions.retain(|question| question.key != key);
        if asking.questions.is_empty() {
            asking.due = None;
        }
    }

    /// The call is over for the application, and with it what it asked. `Err`: it was over before.
    fn withdraw_all(&mut self, call: CallId) -> Result<(), Undeliverable> {
        let Some(asking) = self.calls.get_mut(&call).and_then(|call| call.asking.as_mut()) else { return Ok(()) };
        if asking.is_done() {
            return Err(Undeliverable::Gone);
        }
        asking.due = None;
        for question in std::mem::take(&mut asking.questions) {
            self.incoming(Incoming::Answered { call, key: question.key, answer: None });
        }
        Ok(())
    }

    /// What both sides declared, for the exchange that this call belongs to. `None` when it is over, or when nothing can be asked in it: before
    /// `notifications/initialized`, and in other requests of 2026-07-28 than those that can be answered with questions.
    pub fn declared(&self, call: CallId) -> Option<Declared> {
        let state = self.calls.get(&call)?;
        match state.era {
            Era::Legacy => self.declared_in(self.streams.get(&call)?.session.as_deref()?),
            Era::Modern => {
                let asking = state.asking.as_ref().filter(|asking| !asking.is_done())?;
                Some(Declared { era: Era::Modern, session: None, client: asking.declared.clone(), own: None })
            }
        }
    }

    /// The same for a session of 2025-11-25.
    pub fn declared_in(&self, session: &str) -> Option<Declared> {
        let state = self.sessions.get(session).filter(|state| state.ready)?;
        let (client, own) = (state.client.clone(), state.own.clone());
        Some(Declared { era: Era::Legacy, session: Some(session.to_owned()), client, own })
    }

    /// Answer the call with its questions. It goes on when the client is back.
    fn put_questions(&mut self, now: Millis, call: CallId) {
        let Some(mut state) = self.calls.remove(&call) else { return };
        if let Some(asking) = &mut state.asking {
            asking.due = None;
            let name = std::mem::take(&mut asking.next_state);
            let mut entries = Vec::new();
            for question in &mut asking.questions {
                question.sent = true;
                entries.push(format!("{}:{}", json::quote(&question.key), question.entry));
            }
            let (id, entries, quoted) = (state.id.json(), entries.join(","), json::quote(&name));
            let text = format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"resultType":"input_required","inputRequests":{{{entries}}},"requestState":{quoted}}}}}"#
            );
            if let Ok(message) = Message::parse(&text) {
                self.write_answer(now, call, &message, None, Era::Modern, None);
            }
            let until = self.config.await_input_ms.map(|limit| now.saturating_add(limit));
            asking.away = Some(Away { state: name.clone(), until, outcome: None });
            self.states.insert(name, call);
        }
        self.calls.insert(call, state);
    }

    /// The questions that are due go out, and clients that did not come back are given up.
    fn go_on_asking(&mut self, now: Millis) {
        let is_due =
            |call: &Call| call.asking.as_ref().and_then(|asking| asking.deadline()).is_some_and(|due| due <= now);
        let due: Vec<CallId> = self.calls.iter().filter(|(_, call)| is_due(call)).map(|(id, _)| *id).collect();
        for id in due {
            let away = self.calls.get(&id).and_then(|call| call.asking.as_ref()?.away.as_ref());
            let Some(away) = away else {
                self.put_questions(now, id);
                continue;
            };
            let (state, done) = (away.state.clone(), away.outcome.is_some());
            self.states.remove(&state);
            self.calls.remove(&id);
            if !done {
                self.incoming(Incoming::Cancelled { call: id });
            }
        }
    }

    /// A request to the client that belongs to a call. Only 2025-11-25 with sessions has it.
    pub fn ask(&mut self, now: Millis, call: CallId, text: &str) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        if state.era == Era::Modern {
            return Err(Undeliverable::NoServerRequests);
        }
        let session = self.streams.get(&call).and_then(|stream| stream.session.clone());
        // Without a session the answer could not be matched to this server's request.
        let session = session.ok_or(Undeliverable::NoStream)?;
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        let id = self.new_request(&session, &message)?;
        self.carry(now, call, &message)?;
        if let Some(session) = self.sessions.get_mut(&session) {
            session.asked.push(id);
        }
        Ok(())
    }

    /// The id of a request to the client, if no open one has it.
    fn new_request(&self, session: &str, message: &Message) -> Result<Id, Undeliverable> {
        let Kind::Request { id, .. } = &message.kind else { return Err(Undeliverable::WrongMessage) };
        let taken = self.sessions.get(session).is_some_and(|session| session.asked.contains(id));
        if taken { Err(Undeliverable::WrongMessage) } else { Ok(id.clone()) }
    }

    /// A notification outside any call. It goes to one GET stream (2025-11-25, Multiple Connections).
    pub fn notify_session(&mut self, now: Millis, session: &str, text: &str) -> Result<(), Undeliverable> {
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        if !matches!(message.kind, Kind::Notification { .. }) {
            return Err(Undeliverable::WrongMessage);
        }
        self.withdraws(session, &message);
        let stream = self.stream_of(session)?;
        self.carry(now, stream, &message)
    }

    /// A request to the client outside any call.
    pub fn ask_session(&mut self, now: Millis, session: &str, text: &str) -> Result<(), Undeliverable> {
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        let id = self.new_request(session, &message)?;
        let stream = self.stream_of(session)?;
        self.carry(now, stream, &message)?;
        if let Some(session) = self.sessions.get_mut(session) {
            session.asked.push(id);
        }
        Ok(())
    }

    fn stream_of(&self, session: &str) -> Result<CallId, Undeliverable> {
        if !self.sessions.contains_key(session) {
            return Err(Undeliverable::Gone);
        }
        let mut streams =
            self.streams.iter().rev().filter(|(_, stream)| {
                stream.standalone && !stream.finished && stream.session.as_deref() == Some(session)
            });
        // The newest, and a connected one first. A resumable one keeps the message until the client is back.
        let connected = streams.clone().find(|(_, stream)| stream.exchange.is_some());
        connected.or_else(|| streams.next()).map(|(id, _)| *id).ok_or(Undeliverable::NoStream)
    }

    /// Write one message of a call or session before the response, if it can reach the client.
    fn carry(&mut self, now: Millis, id: CallId, message: &Message) -> Result<(), Undeliverable> {
        let stream = self.streams.get(&id).ok_or(Undeliverable::Gone)?;
        if stream.exchange.is_none() && !stream.resumable {
            return Err(Undeliverable::NoStream);
        }
        self.ensure_open(now, id);
        self.emit(now, id, &message.line());
        Ok(())
    }

    /// Close the connection of a call that takes long, and let the client come back for the rest (2025-11-25, Sending Messages to the Server).
    pub fn release(&mut self, call: CallId) -> Result<(), Undeliverable> {
        let stream = self.streams.get(&call).ok_or(Undeliverable::Gone)?;
        let exchange = stream.exchange.ok_or(Undeliverable::Gone)?;
        if !stream.resumable || !stream.opened || stream.finished {
            return Err(Undeliverable::NotResumable);
        }
        let text = sse::encode(None, Some(self.config.retry_ms), "");
        self.actions.push_back(Action::Write { exchange, text });
        self.end_exchange(call);
        Ok(())
    }

    // ---- listen ----

    /// Accept a listen. `honored` must lie within what the client asked for (2026-07-28, Subscriptions).
    pub fn acknowledge(&mut self, now: Millis, call: CallId, honored: Filter) -> Result<(), Undeliverable> {
        let state = self.calls.get_mut(&call).ok_or(Undeliverable::Gone)?;
        let id = state.id.json();
        let listen = state.listen.as_mut().ok_or(Undeliverable::WrongCall)?;
        let asked = &listen.asked;
        let within = (asked.tools || !honored.tools)
            && (asked.prompts || !honored.prompts)
            && (asked.resources || !honored.resources)
            && honored.uris.iter().all(|uri| asked.uris.contains(uri))
            && honored
                .other
                .iter()
                .all(|(name, value)| asked.other.iter().any(|(asked, whole)| asked == name && is_part(value, whole)));
        if !within || listen.honored.is_some() {
            return Err(Undeliverable::NotAskedFor);
        }
        let text = tagged(ACKNOWLEDGED, &id, &format!(r#""notifications":{}"#, filter_json(&honored)));
        listen.honored = Some(honored);
        self.ensure_open(now, call);
        self.emit(now, call, &text);
        Ok(())
    }

    /// Tell every listen that asked for it. The result says how many did.
    pub fn changed(&mut self, now: Millis, change: &Change) -> usize {
        let wants = |filter: &Filter| match change {
            Change::Tools => filter.tools,
            Change::Prompts => filter.prompts,
            Change::Resources => filter.resources,
            Change::Resource { subscribed, .. } => filter.uris.contains(subscribed),
        };
        let mut told = Vec::new();
        for (call, state) in &self.calls {
            let honored = state.listen.as_ref().and_then(|listen| listen.honored.as_ref());
            if honored.is_some_and(wants) {
                told.push((*call, state.id.json()));
            }
        }
        for (call, id) in &told {
            let text = match change {
                Change::Tools => tagged("notifications/tools/list_changed", id, ""),
                Change::Prompts => tagged("notifications/prompts/list_changed", id, ""),
                Change::Resources => tagged("notifications/resources/list_changed", id, ""),
                Change::Resource { uri, .. } => {
                    tagged("notifications/resources/updated", id, &format!(r#""uri":{}"#, json::quote(uri)))
                }
            };
            self.emit(now, *call, &text);
        }
        told.len()
    }

    /// Tell one listen something that this code does not know, under a member of [`Filter::other`] that was honored. The
    /// notification gets the id of the subscription.
    pub fn notify_listen(&mut self, now: Millis, call: CallId, text: &str) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        let listen = state.listen.as_ref().ok_or(Undeliverable::WrongCall)?;
        if listen.honored.as_ref().is_none_or(|honored| honored.other.is_empty()) {
            return Err(Undeliverable::NotAskedFor);
        }
        let message = Message::parse(text).map_err(|_| Undeliverable::WrongMessage)?;
        // These have methods of their own here, which check that they were asked for.
        const OWN: [&str; 6] = [
            ACKNOWLEDGED,
            "notifications/cancelled",
            "notifications/tools/list_changed",
            "notifications/prompts/list_changed",
            "notifications/resources/list_changed",
            "notifications/resources/updated",
        ];
        let line = match &message.kind {
            Kind::Notification { method } if !OWN.contains(&method.as_str()) => {
                with_subscription(&message, method, &state.id.json()).ok_or(Undeliverable::WrongMessage)?
            }
            _ => return Err(Undeliverable::WrongMessage),
        };
        self.emit(now, call, &line);
        Ok(())
    }

    /// End a listen in order (2026-07-28, Subscriptions).
    pub fn end_listen(&mut self, now: Millis, call: CallId) -> Result<(), Undeliverable> {
        let state = self.calls.get(&call).ok_or(Undeliverable::Gone)?;
        if state.listen.as_ref().is_none_or(|listen| listen.honored.is_none()) {
            return Err(Undeliverable::WrongCall);
        }
        let id = state.id.json();
        let cancelled = tagged("notifications/cancelled", &id, &format!(r#""requestId":{id}"#));
        let result = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"resultType":"complete","_meta":{{"{SUBSCRIPTION_ID}":{id}}}}}}}"#
        );
        self.emit(now, call, &cancelled);
        self.emit(now, call, &result);
        self.finish(Some(now), call);
        Ok(())
    }

    // ---- time ----

    pub fn deadline(&self) -> Option<Millis> {
        let connected = self.streams.values().filter(|stream| stream.exchange.is_some());
        let silent = self
            .config
            .keepalive_ms
            .and_then(|every| connected.map(|stream| stream.last_write.saturating_add(every)).min());
        let idle = self
            .config
            .session_idle_ms
            .and_then(|limit| self.sessions.values().map(|session| ends_at(session, limit).unwrap_or(0)).min());
        let asking = self.calls.values().filter_map(|call| call.asking.as_ref()?.deadline()).min();
        [silent, idle, asking].into_iter().flatten().min()
    }

    pub fn on_time(&mut self, now: Millis) {
        self.go_on_asking(now);
        self.end_idle_sessions(now);
        self.keep_alive(now);
    }

    /// End each session that nobody used for `session_idle_ms`. One with an open connection or call is in use.
    fn end_idle_sessions(&mut self, now: Millis) {
        let Some(limit) = self.config.session_idle_ms else { return };
        for session in self.sessions.values_mut() {
            session.last_use.get_or_insert(now);
        }
        let due = self.sessions.iter().filter(|(_, session)| ends_at(session, limit).is_some_and(|end| end <= now));
        let due: Vec<String> = due.map(|(name, _)| name.clone()).collect();
        for name in due {
            let connected = self
                .streams
                .values()
                .any(|stream| stream.exchange.is_some() && stream.session.as_deref() == Some(name.as_str()));
            match self.sessions.get_mut(&name) {
                // In use without a new request, so it is looked at again later.
                Some(session) if connected || !session.calls.is_empty() => session.last_use = Some(now),
                _ => {
                    self.end_session(&name);
                }
            }
        }
    }

    /// Write a comment on each stream that was silent for `keepalive_ms`, so that no proxy takes the connection for dead.
    fn keep_alive(&mut self, now: Millis) {
        let Some(every) = self.config.keepalive_ms else { return };
        let silent: Vec<CallId> = self
            .streams
            .iter()
            .filter(|(_, stream)| stream.exchange.is_some() && stream.last_write.saturating_add(every) <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in silent {
            self.ensure_open(now, id);
            if let Some(stream) = self.streams.get_mut(&id) {
                stream.last_write = now;
                if let Some(exchange) = stream.exchange {
                    self.actions.push_back(Action::Write { exchange, text: sse::COMMENT.to_owned() });
                }
            }
        }
    }

    // ---- streams ----

    fn begin(&mut self, now: Millis, exchange: ExchangeId, session: Option<String>, resumable: bool) -> CallId {
        let id = CallId(self.next);
        self.next += 1;
        self.add_stream(id, now, exchange, session, resumable);
        id
    }

    /// The client of a call is back with a new request.
    fn attach(&mut self, now: Millis, exchange: ExchangeId, call: CallId) {
        self.add_stream(call, now, exchange, None, false);
    }

    fn add_stream(&mut self, id: CallId, now: Millis, exchange: ExchangeId, session: Option<String>, resumable: bool) {
        let stream = Stream {
            session,
            resumable,
            exchange: Some(exchange),
            opened: false,
            next: 1,
            finished: false,
            standalone: false,
            replay: None,
            last_write: now,
        };
        self.streams.insert(id, stream);
        self.exchanges.insert(exchange, id);
    }

    /// Send the head of an event stream, and the first event when the stream can be resumed.
    fn ensure_open(&mut self, now: Millis, id: CallId) {
        let Some(stream) = self.streams.get_mut(&id) else { return };
        let Some(exchange) = stream.exchange else { return };
        if std::mem::replace(&mut stream.opened, true) {
            return;
        }
        stream.last_write = now;
        let mut fields = stream_fields();
        if self.calls.get(&id).is_some_and(|call| call.initialize) {
            fields.extend(stream.session.clone().map(|session| (fields::SESSION.to_owned(), session)));
        }
        let first = stream.resumable.then(|| sse::encode(Some(&event_id(id, 0)), Some(self.config.retry_ms), ""));
        self.actions.push_back(Action::Open { exchange, fields });
        if let Some(text) = first {
            self.actions.push_back(Action::Write { exchange, text });
        }
    }

    fn emit(&mut self, now: Millis, id: CallId, line: &str) {
        let Some(stream) = self.streams.get_mut(&id) else { return };
        let number = stream.next;
        let text = if stream.resumable {
            stream.next += 1;
            sse::encode(Some(&event_id(id, number)), None, line)
        } else {
            sse::encode(None, None, line)
        };
        if let (true, Some(session)) = (stream.resumable, stream.session.clone()) {
            self.actions.push_back(Action::Store { session, stream: id, number, event: text.clone() });
        }
        if let Some(waiting) = &mut stream.replay {
            waiting.events.push((number, text));
        } else if let Some(exchange) = stream.exchange {
            stream.last_write = now;
            self.actions.push_back(Action::Write { exchange, text });
        }
    }

    /// No more messages for this call. A stream that can be resumed stays for a client that comes back.
    fn finish(&mut self, now: Option<Millis>, id: CallId) {
        let call = self.calls.remove(&id);
        self.close_response(id);
        let Some(stream) = self.streams.get_mut(&id) else { return };
        stream.finished = true;
        let resumable = stream.resumable;
        let state = stream.session.as_ref().and_then(|session| self.sessions.get_mut(session));
        let mut drop = if resumable { None } else { Some(id) };
        if let Some(state) = state {
            state.last_use = now;
            if let Some(call) = call {
                state.calls.remove(&call.id);
            }
            if resumable {
                state.finished.push_back(id);
                if state.finished.len() > self.config.keep_finished {
                    drop = state.finished.pop_front();
                }
            }
        }
        if let Some(old) = drop {
            self.end_exchange(old);
            // A GET that waits for these events still needs a response.
            if let Some(waiting) = self.streams.remove(&old).and_then(|stream| stream.replay) {
                self.refuse_replay(waiting.exchange);
            }
        }
    }

    /// End whatever response is open for a stream. HTTP needs one even when no answer was written.
    fn close_response(&mut self, id: CallId) {
        let Some(stream) = self.streams.get_mut(&id) else { return };
        if let (Some(exchange), false) = (stream.exchange, stream.opened) {
            stream.opened = true;
            self.actions.push_back(Action::Open { exchange, fields: stream_fields() });
        }
        self.end_exchange(id);
    }

    fn end_exchange(&mut self, id: CallId) {
        let Some(stream) = self.streams.get_mut(&id) else { return };
        if let Some(exchange) = stream.exchange.take() {
            self.exchanges.remove(&exchange);
            self.actions.push_back(Action::End { exchange });
        }
    }

    fn accepted(&mut self, exchange: ExchangeId) {
        self.actions.push_back(Action::Reply { exchange, status: 202, fields: Fields::new(), body: None });
    }

    fn incoming(&mut self, incoming: Incoming) {
        self.actions.push_back(Action::Incoming(incoming));
    }
}

/// The requests that can be answered with questions. MCP forbids it for any other.
pub(crate) const INTERACTIVE: [&str; 3] = ["tools/call", "prompts/get", "resources/read"];

/// Members of the parameters that belong to one round and not to the call.
pub(crate) const OF_A_ROUND: [&str; 3] = ["_meta", "inputResponses", "requestState"];

/// A loopback or private address, or another one that is never seen on the public network: link-local, unspecified, or shared by a carrier.
fn is_inside(from: &str) -> bool {
    let address = from.split_once('/').map_or(from, |(address, _)| address);
    match address.parse::<IpAddr>().map(|address| address.to_canonical()) {
        Ok(IpAddr::V4(address)) => {
            let [first, second, ..] = address.octets();
            let shared = first == 100 && second & 0xc0 == 0x40;
            address.is_loopback()
                || address.is_private()
                || address.is_link_local()
                || address.is_unspecified()
                || shared
        }
        Ok(IpAddr::V6(address)) => {
            address.is_loopback()
                || address.is_unique_local()
                || address.is_unicast_link_local()
                || address.is_unspecified()
        }
        Err(_) => false,
    }
}

/// Whether this is a success with an empty result, such as the answer to `ping`. It holds nothing that anybody could fail to read.
fn is_empty(message: &Message) -> bool {
    let result = message.at(&["result"]).ok().flatten().map(json::object);
    matches!(result, Some(Ok(Some(object))) if object.members().next().is_none())
}

fn own_state(new_secret: &mut dyn FnMut() -> String) -> String {
    format!("{OWN_STATE}{}", new_secret())
}

/// Whether these are the parameters of the same call, both as JSON.
fn repeats(first: &str, params: &str) -> bool {
    let (Ok(Some(first)), Ok(Some(params))) = (json::object(first), json::object(params)) else { return false };
    let is_own = |(name, _): &(&str, &str)| !OF_A_ROUND.contains(name);
    let others: BTreeMap<&str, &str> = params.members().filter(is_own).collect();
    first.members().filter(is_own).count() == others.len()
        && first
            .members()
            .filter(is_own)
            .all(|(name, value)| others.get(name).is_some_and(|other| json::same(value, other)))
}

fn owned((name, value): (&str, &str)) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

/// The object `capabilities` in the parameters or the result of a message.
fn capabilities(message: &Message, part: &str) -> Option<String> {
    let found = message.at(&[part, "capabilities"]).ok().flatten()?;
    found.starts_with('{').then(|| found.to_owned())
}

/// Members of a listen filter.
const TOOLS: &str = "toolsListChanged";
const PROMPTS: &str = "promptsListChanged";
const RESOURCES: &str = "resourcesListChanged";
const SUBSCRIPTIONS: &str = "resourceSubscriptions";

fn ends_at(session: &Session, idle: Millis) -> Option<Millis> {
    session.last_use.map(|last| last.saturating_add(idle))
}

fn event_id(stream: CallId, number: u64) -> String {
    format!("{}-{number}", stream.0)
}

fn stream_fields() -> Fields {
    [(fields::CONTENT_TYPE, fields::EVENTS), ("Cache-Control", "no-cache"), ("X-Accel-Buffering", "no")]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .to_vec()
}

fn json_list(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|item| json::quote(item)).collect();
    format!("[{}]", items.join(","))
}

/// A notification that carries the id of its subscription. `id` and `members` are JSON.
fn tagged(method: &str, id: &str, members: &str) -> String {
    let comma = if members.is_empty() { "" } else { "," };
    format!(
        r#"{{"jsonrpc":"2.0","method":"{method}","params":{{"_meta":{{"{SUBSCRIPTION_ID}":{id}}}{comma}{members}}}}}"#
    )
}

/// The notification with the id of its subscription in `_meta`, on one line. `id` is JSON.
fn with_subscription(message: &Message, method: &str, id: &str) -> Option<String> {
    let params = json::object(message.at(&["params"]).ok()?.unwrap_or("{}")).ok()??;
    let member = |(name, value): (&str, &str)| format!("{}:{value}", json::quote(name));
    let mut meta = vec![format!("{}:{id}", json::quote(SUBSCRIPTION_ID))];
    if let Some(own) = params.get("_meta") {
        let own = json::object(own).ok()??;
        meta.extend(own.members().filter(|(name, _)| *name != SUBSCRIPTION_ID).map(member));
    }
    let mut members = vec![format!(r#""_meta":{{{}}}"#, meta.join(","))];
    members.extend(params.members().filter(|(name, _)| *name != "_meta").map(member));
    let (method, members) = (json::quote(method), members.join(","));
    Some(format!(r#"{{"jsonrpc":"2.0","method":{method},"params":{{{members}}}}}"#).replace(['\r', '\n'], " "))
}

/// Whether a filter value is all that was asked for, or some entries of a list that was. Both are JSON.
fn is_part(value: &str, asked: &str) -> bool {
    match (json::elements(value), json::elements(asked)) {
        (Some(entries), Some(asked)) => entries.iter().all(|entry| asked.contains(entry)),
        _ => value == asked,
    }
}

/// The filter that a listen asks for. `None` when it is no filter.
pub fn read_filter(message: &Message) -> Option<Filter> {
    let text = message.at(&["params", "notifications"]).ok()??;
    let filter = json::object(text).ok()??;
    let flag = |name: &str| match filter.get(name) {
        None | Some("false") => Some(false),
        Some("true") => Some(true),
        Some(_) => None,
    };
    let uris = match filter.get(SUBSCRIPTIONS) {
        None => Vec::new(),
        Some(list) => json::elements(list)?.into_iter().map(json::string).collect::<Option<Vec<String>>>()?,
    };
    let known = [TOOLS, PROMPTS, RESOURCES, SUBSCRIPTIONS];
    let other = filter.members().filter(|(name, _)| !known.contains(name));
    Some(Filter {
        tools: flag(TOOLS)?,
        prompts: flag(PROMPTS)?,
        resources: flag(RESOURCES)?,
        uris,
        other: other.map(|(name, value)| (name.to_owned(), value.to_owned())).collect(),
    })
}

fn filter_json(filter: &Filter) -> String {
    let mut members = Vec::new();
    for (name, on) in [(TOOLS, filter.tools), (PROMPTS, filter.prompts), (RESOURCES, filter.resources)] {
        if on {
            members.push(format!(r#""{name}":true"#));
        }
    }
    if !filter.uris.is_empty() {
        members.push(format!(r#""{SUBSCRIPTIONS}":{}"#, json_list(&filter.uris)));
    }
    members.extend(filter.other.iter().map(|(name, value)| format!("{}:{value}", json::quote(name))));
    format!("{{{}}}", members.join(",")).replace(['\r', '\n'], " ")
}
