//! The `Connector` and `Link` of the MCP kind on `mcp-streamable-http`. It only translates. What a message means, and what
//! may be sent again, is decided by the kind. How a message travels is decided by the engine.
//!
//! It works on any host of the engine and in any runtime, or without one. Whatever goes on after a caller has left is done in the
//! host's reports and timers, so nothing is spawned.
//!
//! The feature `serve` is on by default: `clients` and `runs`, for a program that serves clients and asks them something. Without it this only
//! calls, and a source that describes a client is refused.
#[cfg(feature = "serve")]
pub mod clients;
mod room;
#[cfg(feature = "serve")]
pub mod runs;

use mcp_streamable_http::{
    Millis,
    address::Address,
    auth::Challenge,
    client::{Asker, Config, Failure, LeftSession, Limit, Options, Policy, Visit},
    driver::{FAREWELL, Settings},
    host::{Ending, Reach, Unopened},
    message::{Id, Message},
};
use openbindings::{JsonObject, JsonValue};
#[cfg(feature = "serve")]
use openbindings_invocation::Context;
#[cfg(feature = "serve")]
use openbindings_mcp::link::Opened;
use openbindings_mcp::{
    ask::{Answerer, Offers},
    common::Common,
    data::Server,
    link::{
        self, Connector, Declined, Demand, Joined, Link, Obstacle, Outgoing, Parting, Received, Supplied, Work,
        reply_to,
    },
    wire::{ClientInfo, Extensions},
};
use room::{Line, Room, Turn, withdraws};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    future::{Future, pending, ready},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

/// How long this host waits, in milliseconds. MCP names none of these times.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For a server to accept the cancellation of a request, before the last message of a link that ends goes out.
    pub accept: Millis,
    /// For the stream that a 2025-11-25 session listens on, after the server accepted its beginning and before the first request. A server may send
    /// nothing at all on it until it has a message, and then this time passes once for each session.
    pub ready: Millis,
    /// For the handle of a task whose caller has gone. Only then can the task be cancelled.
    pub linger: Millis,
    /// For the answer to the withdrawal of a subscription, whose result nobody needs. The next subscription to the same address waits for
    /// it, because the server could take the two in the wrong order. After this time the withdrawal is cancelled and the next one goes
    /// out all the same. **If the server then carries out the old withdrawal late, it ends the new subscription, and that invocation
    /// stays open without changes and without a sign.** So the host is told ([`Notice::Unwithdrawn`]).
    pub withdraw: Millis,
    /// Between two questions about a task, at least. The server may ask for more.
    pub pause: Millis,
    /// For notices and the end of a session after everybody has left.
    pub farewell: Millis,
}
impl Default for Waits {
    fn default() -> Self {
        Self { accept: 30_000, ready: 1000, linger: 10_000, withdraw: 10_000, pause: 1000, farewell: FAREWELL }
    }
}

/// The address, and the fields with their names in lower case and sorted by them.
type Key = (String, Vec<(String, String)>);

#[derive(Clone)]
struct Shared {
    room: Arc<Room>,
    common: Arc<Common>,
    /// The key has the fields with which it began, and not those after new authorization.
    first: bool,
}

/// What a host decided about new authorization. It can move between threads, because the links of a shared session share one.
pub type Decision = Pin<Box<dyn Future<Output = Option<link::Fields>> + Send>>;

/// Who obtains new authorization. The duties are those of [`Connector::authorize`]. **The work may outlive the invocation**, when its session stays
/// open for a question that is kept as a task. In a shared session it is also asked for the stream of
/// messages that belong to no invocation, and for the answers that this connector gave itself. **Then `method` is `None`**, and `asked`
/// counts from the last invocation that entered the session.
pub type Authorize = Arc<dyn Fn(&Server, Demand) -> Decision + Send + Sync>;

/// The longest time that a request with this method may be open. `None`: it may stay open for ever, and a question that the other side could not
/// read then waits for ever. Also asked for `notifications/initialized`, for which [`Config::stale_ms`] holds as well.
pub type Longest = Arc<dyn Fn(&str) -> Option<Millis> + Send + Sync>;

/// The extensions of MCP by which this host obtains authorization from this server, such as `io.modelcontextprotocol/oauth-client-credentials`.
pub type AuthorizesBy = Arc<dyn Fn(&Server) -> Extensions + Send + Sync>;

/// What a host should know although it ends no call. The traits of the kind have no way for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A redirect led a message to this origin, which is not that of the source. It got neither the context of the call nor the host's
    /// fields.
    OtherOrigin { origin: String },
    /// This origin asked for credentials and got none, because a redirect led there. The call just fails, since a login would not help. It
    /// is the source's own origin when a further redirect led back.
    Withheld { origin: String },
    /// The stream for messages outside a request broke and is open again, and the server had named no place to go on from. **What it sent
    /// in between is lost**, such as the news that a resource changed. Whoever relies on these has to read the resource again.
    Gap,
    /// The server answered so many messages of this session in a row with 400. If it does not know the session, every later call in it
    /// fails too, until [`HttpConnector::end_sessions`]. This is a suspicion, because 400 can have any other reason.
    SessionDoubtful { refusals: u32 },
    /// The server did not answer the withdrawal of a subscription to this resource within [`Waits::withdraw`]. If it still carries it out,
    /// a later subscription to the same resource ends without a sign.
    Unwithdrawn { resource: String },
    /// A call or messages were lost because of this setting of the host: `max_event_id`, `max_message` or `resumed` of `config`, or
    /// `backlog`. For a call the caller hears no more than that its answer is lost, since it may have run. For a program that serves clients it
    /// is also what refused a client or a question: `max_sessions`, `max_sessions_each`, `max_asking`, `max_asking_each` or `most_rounds`.
    Limited { setting: &'static str },
    /// The host's new authorization has fields with these names, which this transport writes itself or cannot send. Nothing of it was used, and
    /// the session keeps what it had.
    Unusable { fields: Vec<String> },
    /// A server refused once more, and [`HttpConnector::authorize`] was not asked again because of this limit. `asked`: how often it was, in this
    /// invocation, or for what belongs to a shared session itself since the last invocation entered it. That one has no `method`, and its limit is
    /// [`HttpConnector::most_asked_between`].
    AskedEnough { method: Option<String>, status: u16, asked: usize, limit: link::AskLimit },
    /// A client sent an error without an id while so many questions to it were open. Nobody can tell which one it means, so all of them go on
    /// (`clients::Clients`).
    Unassigned { open: usize },
    /// The program that serves clients cannot tell them apart, because it knows nothing of them but a loopback or private address. So the bound for
    /// each of them does not hold, only the one for all. Told once. A name for each client (`Setup::client`) or a principal changes that.
    ClientsUnknown,
    /// The other side sent an error without an id, and nobody can tell which request it is about, if any. No call ended because of it.
    /// `message` is what it sent.
    StrayError { message: String },
    /// A 2025-11-25 task may go on that no invocation follows any more and that was not cancelled. **Work and cost may go on.** Nobody else knows
    /// the id. `status` is the last state that the server named, and `message` the text that came with it, which is the server's word. This says
    /// nothing about the session: it stays open only when [`Notice::LeftSession`] comes as well. Without that, a session of this invocation alone
    /// ends with it, and a server may end the task then.
    LeftTask { task: String, status: Option<String>, message: Option<String> },
    /// The server answered the request for the stream outside of a request with 404, and began another session when it was asked to. So it offers
    /// no such stream. **What it has to say outside a request does not come,** such as the news that a resource changed. Its calls work. The first
    /// session may stay open at the server for as long as that keeps one, because it said that there is none.
    NoStream,
    /// The DELETE of a session was answered with this redirect, which was not followed. **The session may go on at its server.** `origin`: where it
    /// led to, if that is known. Nothing was sent there. A DELETE goes only to the origin of the source and to the one that gave the session.
    NotEnded { status: u16, origin: Option<String> },
    /// An answer to a question of the server was not taken, and the link that sent it has gone, so no invocation hears of it. **Whatever waits for
    /// it at the server, such as a task, may go on waiting.** `status`: with this it was refused, or answered from an origin that does not have the
    /// session. `None`: it could not be sent any more, because the session was over, or there was no outcome, for example because
    /// [`Waits::farewell`] was over. In the second case it may have arrived, or a part of it. It is not sent again.
    UntakenAnswer { status: Option<u16> },
    /// The connection is closed, and this session of 2025-11-25 stays open at the server, because somebody was told of work that goes on in it: the
    /// caller has the handle of a task, or [`Notice::LeftTask`] said so as well. **A host that is done with it ends it with
    /// [`HttpConnector::end_left`].** Otherwise the server decides how long it lives. The id and the credentials are for this host alone, so they
    /// are not in what `Debug` shows.
    LeftSession { session: LeftSession },
}

/// Gets the address of the server as the source has it, **with its query, which can hold a key**, and the notice.
pub type Notify = Arc<dyn Fn(&str, &Notice) + Send + Sync>;

/// Whether a host can ask for an address exactly as it is written, see [`HttpConnector::can_ask`].
pub type CanAsk = Arc<dyn Fn(&Address) -> bool + Send + Sync>;

type Sessions = Mutex<BTreeMap<Key, Shared>>;

fn locked(sessions: &Sessions) -> MutexGuard<'_, BTreeMap<Key, Shared>> {
    sessions.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reaches `Server::Url`. A host that also starts programs asks another connector for those. Clones share their sessions.
#[derive(Clone)]
pub struct HttpConnector {
    /// The host, such as `mcp_streamable_http::native::client::start`.
    pub reach: Reach,
    /// `policy` is the one given to the constructor. It is asked for every address, that of the source included, and may refuse it. It is asked in
    /// preflight, before the caller is asked for context, and again when the connection is made or a shared session is joined, so more than once
    /// for one invocation. So it only looks up what is decided already, and asks nobody. It must not call this connector. `redirects` is the most
    /// in a row. `fields` are sent as well. Those of a source are added to them. `listen` keeps the stream open on which a 2025-11-25 session
    /// sends what belongs to no request.
    pub config: Config,
    pub waits: Waits,
    /// The most bytes of messages that may wait for one invocation while it is not read. One message is always taken. An
    /// invocation in a shared session that falls further behind ends as lost. One with a connection of its own holds up
    /// the server instead, except while it waits for the outcome of a notification. A server that is held up gets no answer to
    /// `ping` meanwhile, and may close the session.
    pub backlog: usize,
    /// **A connector that shares serves one user only.** It cannot tell users apart: every invocation through it and its clones with
    /// the same address and the same fields has one session, for sources with `"session": "shared"`. Those with another address or
    /// other credentials never meet in one. A session lasts until [`HttpConnector::end_sessions`], until `idle` has passed, or until
    /// the connector is dropped.
    pub share: bool,
    /// How long a shared session may go without an invocation before it ends. What it keeps, such as a subscription that nobody
    /// withdrew, ends with it. `None`: such a session has no limit. The value at the beginning of the last invocation counts.
    pub idle: Option<Millis>,
    /// MCP says that every request should have a limit, that a host should be able to set it for each request, and names no
    /// time, so there is none here. It is never asked about `subscriptions/listen`. The time runs from the moment at which the request
    /// was sent until its end, also while the caller does not read. A call that is over it is cancelled and may have run. **`None`: a question can
    /// wait for ever.** That happens when the server never answers, when it stops reading in the middle of a large question, and also when it could
    /// not read the question, says so without an id, and nobody can tell which
    /// one it means ([`Notice::StrayError`]). Then only the caller can end it. Asked about `initialize` and `server/discover` too.
    /// Once such a limit is over, nothing was called, and the server is not taken for an older one.
    pub longest: Option<Longest>,
    /// Hears what ends no call. The constructor asks for it, because nobody else would hear of a gap. It is called in the reports and timers of the
    /// host, so it should return at once. It may call this connector, also `end_sessions`. A clone that the function keeps never ends, so let it
    /// keep a weak one.
    pub notify: Notify,
    /// Who this client says it is, to every server that it asks. The people behind a server want to know the application. The value from the
    /// constructor names only the implementation of the kind, **so a host should name itself here.** Nothing follows from it.
    pub client_info: ClientInfo,
    /// By which extensions this host obtains authorization, for servers that want to know ([`AuthorizesBy`]). Asked for each invocation and
    /// declared to that server, whatever is bound. It only declares: `authorize` or `config.fields` have to bring the credentials. `None`: nothing
    /// is declared.
    pub authorizes_by: Option<AuthorizesBy>,
    /// Who answers what a server asks of its client, such as a form for a person. What it offers is declared to every server, so a host
    /// that offers less to some needs a connector for them. When a redirect led to another
    /// origin, the question names the one that really asked.
    pub answerer: Option<Arc<dyn Answerer + Send + Sync>>,
    /// Who decides when a server wants new authorization. `None`: there is none, and what was refused ends as the kind says.
    pub authorize: Option<Authorize>,
    /// How often `authorize` may be asked in one invocation, together with the session that stays after it for questions that are kept. `None`:
    /// without a limit. **A server that sends something each time and then refuses again can then ask for ever.** The count is in
    /// [`Demand::asked`]. The same message is never asked about more than [`link::MOST_ATTEMPTS`] times in a row.
    pub most_asked: Option<usize>,
    /// How often `authorize` may be asked for what belongs to a shared session itself, between two invocations that enter it: the stream for other
    /// messages, and the answers that this connector gave itself. No invocation counts these, so `most_asked` says nothing about them. `None`:
    /// without a limit, with the same danger.
    pub most_asked_between: Option<usize>,
    /// Which addresses this host can ask, among those that the engine can ([`Address::parse`]). `None`: all of them, which is right for a host that
    /// sends [`Address::target`] as it is, such as the native one. **A host on `fetch` needs a rule here,** because `fetch` changes some addresses
    /// and cannot read others. After a no the invocation is refused with the reason `implementation`, before anything is sent and before the caller
    /// is asked for context. What the host does not want to ask belongs into `config.policy`, whose no has the reason `host`.
    ///
    /// It is asked about the address of a source, also in preflight and more than once for one invocation, so it should only look at the text. **It
    /// is not asked about redirects:** the host has to refuse such an address itself when it is told to open it.
    pub can_ask: Option<CanAsk>,
    /// The client that this program works for at the moment, for sources that describe a client. A program makes a clone of its connector
    /// for each call that it serves, and sets this with [`clients::Clients::during`]. `None`: such a source is refused, and so it is without
    /// the feature `serve`, which this field needs.
    #[cfg(feature = "serve")]
    pub client: Option<clients::Client>,
    sessions: Arc<Sessions>,
}

impl HttpConnector {
    /// `resumed` is how long a call may wait after its stream broke. MCP sets no limit, so the host has to choose.
    /// `policy` says which addresses are asked at all. Whoever wrote the source chose the first one, and servers choose the others, so the
    /// host has to choose here: [`Policy::any`], [`Policy::outside_stays_outside`] or a rule of its own. `notify` gets every [`Notice`].
    ///
    /// **Set [`Self::longest`] afterwards.** It is `None` here, and then a server that never answers, `server/discover` included, holds an invocation
    /// until its caller cancels.
    pub fn new(reach: Reach, resumed: Limit, policy: Policy, notify: Notify) -> Self {
        Self {
            reach,
            config: Config { policy: Some(policy), ..Config::new(resumed) },
            waits: Waits::default(),
            backlog: 16 << 20,
            share: false,
            idle: None,
            longest: None,
            notify,
            client_info: ClientInfo::default(),
            authorizes_by: None,
            answerer: None,
            authorize: None,
            most_asked: None,
            most_asked_between: None,
            can_ask: None,
            #[cfg(feature = "serve")]
            client: None,
            sessions: Arc::default(),
        }
    }

    /// The next invocation begins a new session. The present ones end when no invocation uses them any more.
    pub fn end_sessions(&self) {
        let sessions = std::mem::take(&mut *locked(&self.sessions));
        drop(sessions);
    }

    /// End a session that an invocation left open ([`Notice::LeftSession`]), with one DELETE. It has the credentials that the session had last. The
    /// `config` of this connector counts for the rest, `policy` too, which is also asked about redirects. The work gives the status of the server,
    /// see [`Ending`]. **The DELETE leaves whether or not anybody waits for that**, and after [`Waits::farewell`] it is given up. After a 401 a
    /// host can put newer credentials into `fields` of the same value and call this again.
    pub fn end_left(&self, session: &LeftSession) -> Result<Ending, Unopened> {
        self.reach.end_session(session, self.config.clone(), self.waits.farewell)
    }

    fn longest(&self, method: &str) -> Option<Millis> {
        // It waits for something that may never happen.
        if method == "subscriptions/listen" {
            return None;
        }
        self.longest.as_ref()?(method)
    }

    fn settings(&self, shared: bool) -> Settings {
        // In a shared session nothing is declared, because a question there belongs to no invocation.
        let asks = self.answerer.is_some() && !shared;
        // The kind says what is answered, and the engine when: also while an invocation is not read, and once for all links. Only what
        // somebody has to be asked about goes to the kind.
        let reply = move |message: &Message| {
            if asks && message.method() != Some("ping") {
                return None;
            }
            reply_to(&read(message)?).map(|reply| (reply.message, reply.fields))
        };
        Settings { ahead: self.backlog, farewell: self.waits.farewell, reply: Some(Arc::new(reply)) }
    }

    fn enter(&self, server: &Server, supplied: Supplied) -> Result<Joined, Declined> {
        let Server::Url(url) = server else { return Err(Declined) };
        // The session may have been opened under another policy, and this one may know more than it did at `can_ask`.
        if !Address::parse(url).is_some_and(|address| self.config.allows(&Visit::First(&address))) {
            return Err(Declined);
        }
        let fields = sent(supplied);
        let key = (url.clone(), sorted(fields.clone()));
        let mut sessions = locked(&self.sessions);
        // `initialize` is sent once in a session, so one that was not opened, or that is over, is replaced. Its `Common` goes with it, because that
        // knows the cursors of that session.
        let all = std::mem::take(&mut *sessions);
        let over = |shared: &Shared| shared.room.finished() || shared.common.given_up();
        let (old, present): (BTreeMap<_, _>, BTreeMap<_, _>) = all.into_iter().partition(|(_, shared)| over(shared));
        *sessions = present;
        let shared = match sessions.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let room = Room::shared(self, url, fields)?;
                entry.insert(Shared { room, common: Arc::default(), first: true })
            }
        };
        let line = Line::new(shared.room.clone(), None, self.waits, Some(Arc::downgrade(&self.sessions)), self.idle);
        // The connector is the keeper of the session, and it answers no question of the server (`settings`).
        let offers = Offers::default();
        let joined = Joined { link: Box::new(HttpLink::new(line)), common: shared.common.clone(), offers };
        drop(sessions);
        drop(old);
        Ok(joined)
    }
}

/// Every field that goes to the server. The document gives some and the context the others, and no name is in both lists. A server cannot tell
/// them apart, so neither does a session.
fn sent(supplied: Supplied) -> Vec<(String, String)> {
    let Supplied { context, mut fixed } = supplied;
    fixed.extend(context);
    fixed
}

fn sorted(fields: Vec<(String, String)>) -> Vec<(String, String)> {
    let lower = |(name, value): (String, String)| (name.to_ascii_lowercase(), value);
    let mut fields: Vec<_> = fields.into_iter().map(lower).collect();
    // Stable, because the order of two fields with one name can mean something.
    fields.sort_by(|one, other| one.0.cmp(&other.0));
    fields
}

/// A shared session has new credentials. An invocation finds it with those with which it began and with the latest ones.
fn rekey(sessions: &Weak<Sessions>, room: &Arc<Room>, fields: link::Fields) {
    let Some(sessions) = sessions.upgrade() else { return };
    let fields = sorted(fields);
    let here = |shared: &Shared| Arc::ptr_eq(&shared.room, room);
    let mut all = locked(&sessions);
    let found = all.iter().filter(|(_, shared)| here(shared)).max_by_key(|(_, shared)| !shared.first);
    let Some(((url, mut known), shared)) = found.map(|(key, shared)| (key.clone(), shared.clone())) else { return };
    known.retain(|(old, _)| !fields.iter().any(|(name, _)| name == old));
    known.extend(fields);
    all.retain(|_, shared| !here(shared) || shared.first);
    // Another session can have these already. Then it stays the one for them.
    all.entry((url, sorted(known))).or_insert(Shared { first: false, ..shared });
}

/// End a shared session that no invocation has entered since the `last` one.
fn retire(sessions: &Weak<Sessions>, room: &Weak<Room>, last: u64) {
    let (Some(sessions), Some(room)) = (sessions.upgrade(), room.upgrade()) else { return };
    let mut all = locked(&sessions);
    // An invocation enters while it holds this lock, so none can come in between.
    let mut old = BTreeMap::new();
    if room.unused_since(last) {
        let every = std::mem::take(&mut *all);
        (old, *all) = every.into_iter().partition(|(_, shared)| Arc::ptr_eq(&shared.room, &room));
    }
    drop(all);
    drop(old);
}

impl Connector for HttpConnector {
    /// `Client` for a program, and for an address that the engine or the rule of the host ([`HttpConnector::can_ask`]) cannot ask as it is written.
    /// `Host` if `config.policy` then says no. **This asks nobody and sends nothing.** While a person or a name server has still to be asked, the
    /// policy says yes, and that question belongs into `connect` and `join`. This connector cannot ask it there, because its policy cannot wait: a
    /// connector around this one does, or, for a name server, the host where it connects. A caller can then still be asked for a token in vain.
    /// The fields decide nothing here.
    fn can_ask(&self, server: &Server, _: &[&str], _: &[(String, String)]) -> Result<(), Obstacle> {
        let Server::Url(url) = server else { return Err(Obstacle::Client) };
        let address = Address::parse(url).ok_or(Obstacle::Client)?;
        if self.can_ask.as_ref().is_some_and(|rule| !rule(&address)) {
            return Err(Obstacle::Client);
        }
        if self.config.allows(&Visit::First(&address)) { Ok(()) } else { Err(Obstacle::Host) }
    }

    /// Declines a program, an address or a field that cannot be used. A failed connection shows only when the first
    /// message is sent, because this transport connects for each exchange.
    fn connect<'a>(&'a self, server: &'a Server, supplied: Supplied) -> Work<'a, Result<Box<dyn Link>, Declined>> {
        Box::pin(async move {
            let Server::Url(url) = server else { return Err(Declined) };
            let (room, own) = Room::own(self, url, sent(supplied))?;
            Ok(Box::new(HttpLink::new(Line::new(room, Some(own), self.waits, None, None))) as Box<dyn Link>)
        })
    }

    /// MCP judges an HTTP server by its answers and not by its silence.
    fn silence<'a>(&'a self, _: &'a Server) -> Work<'a, ()> {
        Box::pin(pending())
    }

    fn wait<'a>(&'a self, _: &'a Server, least_ms: Option<u64>) -> Work<'a, ()> {
        Box::pin(self.reach.sleep(least_ms.unwrap_or(0).max(self.waits.pause)))
    }

    /// Bytes that arrived in time still count, because the host gets one more round for them.
    fn limit<'a>(&'a self, _: &'a Server, method: &str) -> Option<Work<'a, ()>> {
        let time = self.longest(method)?;
        Some(Box::pin(async move {
            self.reach.within(time, pending::<()>()).await;
        }))
    }

    fn answerer<'a>(&'a self, _: &Server) -> Option<&'a dyn Answerer> {
        self.answerer.as_deref().map(|answerer| answerer as &dyn Answerer)
    }

    fn left_task(&self, server: &Server, task: &str, status: Option<&str>, message: Option<&str>) {
        if let Server::Url(url) = server {
            let (status, message) = (status.map(str::to_owned), message.map(str::to_owned));
            (self.notify)(url, &Notice::LeftTask { task: task.to_owned(), status, message });
        }
    }

    fn client_info(&self) -> ClientInfo {
        self.client_info.clone()
    }

    fn authorizes_by(&self, server: &Server) -> Extensions {
        self.authorizes_by.as_ref().map_or_else(Extensions::default, |by| by(server))
    }

    fn authorize(&self, server: &Server, demand: Demand) -> Work<'static, Option<link::Fields>> {
        match &self.authorize {
            Some(authorize) => authorize(server, demand),
            None => Box::pin(ready(None)),
        }
    }

    fn authorization_not_used(&self, server: &Server, members: &[String]) {
        if let Server::Url(url) = server {
            (self.notify)(url, &Notice::Unusable { fields: members.to_vec() });
        }
    }

    fn most_asked(&self, _: &Server) -> Option<usize> {
        self.most_asked
    }

    fn asked_enough(&self, server: &Server, refused: &Demand, limit: link::AskLimit) {
        if let Server::Url(url) = server {
            let Demand { method, status, asked, .. } = refused.clone();
            (self.notify)(url, &Notice::AskedEnough { method, status, asked, limit });
        }
    }

    /// The context is not asked. Whoever set [`HttpConnector::client`] has chosen. Without `serve` the default of the kind holds, which has
    /// no client either.
    #[cfg(feature = "serve")]
    fn client(&self, _: Option<&Context>) -> Option<Opened> {
        self.client.as_ref()?.open()
    }

    fn stray_error(&self, server: Option<&Server>, message: &JsonObject) {
        match server {
            Some(Server::Url(url)) => (self.notify)(url, &Notice::StrayError { message: message.to_json() }),
            #[cfg(feature = "serve")]
            None => {
                if let Some(client) = &self.client {
                    client.stray(message);
                }
            }
            _ => {}
        }
    }

    #[cfg(feature = "serve")]
    fn client_limit<'a>(&'a self, method: &str) -> Work<'a, ()> {
        match &self.client {
            Some(client) => client.limit(method),
            None => Box::pin(pending()),
        }
    }

    fn join<'a>(&'a self, server: &'a Server, supplied: Supplied) -> Option<Work<'a, Result<Joined, Declined>>> {
        self.share.then(|| Box::pin(async move { self.enter(server, supplied) }) as Work<'a, _>)
    }
}

struct HttpLink {
    /// Taken only when the link is dropped.
    line: Option<Line>,
    parting: Option<Parting>,
    /// The places that withdrawals of this link have already, each with its address. The latest for an address counts.
    places: Vec<(String, Turn)>,
}

impl HttpLink {
    fn new(line: Line) -> Self {
        Self { line: Some(line), parting: None, places: Vec::new() }
    }

    /// Give back every place that a later one replaced. **Not in [`Link::take_place`]**: whoever waits is told of it, and so is the host,
    /// which may use the session whose state the kind has locked there.
    fn tidy(&mut self) {
        let mut latest: Vec<(String, Turn)> = Vec::new();
        for (address, turn) in std::mem::take(&mut self.places).into_iter().rev() {
            if !latest.iter().any(|(other, _)| *other == address) {
                latest.push((address, turn));
            }
        }
        latest.reverse();
        self.places = latest;
    }

    /// The place that this message has already, if it is a withdrawal.
    fn placed(&mut self, outgoing: &Outgoing) -> Option<Turn> {
        self.tidy();
        let address = withdraws(outgoing)?;
        let at = self.places.iter().position(|(other, _)| *other == address)?;
        Some(self.places.remove(at).1)
    }
}

impl Drop for HttpLink {
    fn drop(&mut self) {
        let (Some(mut line), parting) = (self.line.take(), self.parting.take()) else { return };
        line.goes();
        line.stops(parting.as_ref());
        let Some(mut parting) = parting else { return };
        // Whoever closes the client waits for these. Each has a connection of its own, and none depends on another.
        while let Parting::AnswerFirst(replies, rest) = parting {
            for reply in replies {
                line.say_last(reply);
            }
            let Some(rest) = rest else { return };
            parting = *rest;
        }
        match parting {
            Parting::AnswerFirst(..) => {}
            Parting::Cancel(id) => line.cancel(id),
            Parting::Send(last) => {
                let turn = self.placed(&last).or_else(|| Some(line.place(withdraws(&last)?)));
                line.part(last, turn);
            }
            Parting::CancelAndSend(id, last) => {
                let turn = self.placed(&last).or_else(|| Some(line.place(withdraws(&last)?)));
                line.cancel_and_part(id, last, turn);
            }
            Parting::AfterAnswer(awaited) => line.hear_out(awaited),
            Parting::Leave => line.leave(),
        }
    }
}

impl Link for HttpLink {
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), link::Failure>> {
        let turn = self.placed(&outgoing);
        match &mut self.line {
            Some(line) => Box::pin(async move { line.send(outgoing, turn) }),
            None => Box::pin(ready(Err(link::Failure::NotSent))),
        }
    }

    fn deliver(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), link::Failure>> {
        match &mut self.line {
            Some(line) => Box::pin(line.deliver(outgoing)),
            None => Box::pin(ready(Err(link::Failure::NotSent))),
        }
    }

    fn receive(&mut self) -> Work<'_, Received> {
        match &mut self.line {
            Some(line) => Box::pin(line.next()),
            None => Box::pin(ready(Received::ENDED)),
        }
    }

    fn on_drop(&mut self, parting: Option<Parting>) {
        self.tidy();
        self.parting = parting;
    }

    fn renew(&mut self, authorization: Option<link::Fields>) -> Result<(), link::NotUsed> {
        self.line.as_ref().map_or(Ok(()), |line| line.renew(authorization))
    }

    /// Whoever subscribes to this address from now on waits for the withdrawal, or until this link ends without one.
    fn take_place(&mut self, address: &str) {
        if let Some(line) = &self.line {
            self.places.push((address.to_owned(), line.place(address.to_owned())));
        }
    }

    fn ends_session(&self) -> bool {
        self.line.as_ref().is_some_and(Line::ends_session)
    }

    fn other_origin(&self) -> Option<String> {
        self.line.as_ref()?.other_origin()
    }

    fn redirected(&self) -> bool {
        self.line.as_ref().is_some_and(Line::redirected)
    }
}

/// The message as the engine takes it.
fn options(outgoing: Outgoing) -> (String, Options) {
    let Outgoing { message, fields, answers, mark: _, gives_up: _, withdraws } = outgoing;
    let answers = answers.map(|asker| asker.origin.map_or(Asker::Home, Asker::Origin));
    // It may begin after the client was closed.
    (message, Options { fields, answers, parting: withdraws, ..Options::default() })
}

fn read(message: &Message) -> Option<JsonValue> {
    JsonValue::parse(message.text().as_bytes()).ok()
}

/// The kind numbers its requests with `u64`.
fn number(id: &Id) -> Option<u64> {
    match id {
        Id::Integer(number) => u64::try_from(*number).ok(),
        Id::Text(_) => None,
    }
}

/// [`link::Failure`] has no word for who asks for credentials, so a caller would send its own to the wrong server or in vain. That is why
/// `Withheld` is `Lost`, and the host hears of it by [`Notice::Withheld`]. It has no word either for what a host could not see. A hidden challenge
/// arrives as an empty list, and a refusal that may be about a hidden session id as its status.
fn failure(why: Failure) -> link::Failure {
    match why {
        Failure::NotSent => link::Failure::NotSent,
        Failure::Status { status, .. }
        | Failure::Unseen { status, .. } => link::Failure::Status(status),
        Failure::Redirect { status: Some(status), location, .. } => {
            link::Failure::Redirected { status, location: location.map(|location| location.0) }
        }
        Failure::SessionGone => link::Failure::Status(404),
        Failure::Authorization { status, challenges, .. } => {
            link::Failure::Unauthorized { status, challenges: challenges_of(challenges) }
        }
        Failure::Lost
        | Failure::Unplaced
        | Failure::Silent
        | Failure::TimedOut
        // The status is another server's. `Lost` is the one word of the kind that neither invites a repetition nor says that nothing
        // was sent.
        | Failure::Elsewhere { .. }
        | Failure::Withheld { .. }
        | Failure::Redirect { status: None, .. }
        | Failure::ContentType(_)
        | Failure::Unreadable(_)
        | Failure::TooLarge
        | Failure::Closed => link::Failure::Lost,
    }
}

fn challenges_of(challenges: Vec<Challenge>) -> Vec<link::Challenge> {
    let same = |Challenge { scheme, parameters, .. }| link::Challenge { scheme, parameters };
    challenges.into_iter().map(same).collect()
}

/// The setting of this host that ended a call. The kind's reason `host` is no word for it, because it says that nothing was sent.
fn limit_of(why: &Failure) -> Option<&'static str> {
    match why {
        Failure::Unplaced => Some("max_event_id"),
        Failure::TooLarge => Some("max_message"),
        Failure::Silent => Some("resumed"),
        _ => None,
    }
}
