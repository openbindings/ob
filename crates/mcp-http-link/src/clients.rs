//! The other direction: a client opened an exchange with the host's own program, and an invocation asks that client something, tells it
//! something or listens to it. [`Clients`] stands between the server half of the engine and the program that serves the clients.
//!
//! ```text
//! let clients = Clients::new(way, pause, longest, notify);
//! while let Some(incoming) = arrivals.recv().await {
//!     let Some(incoming) = clients.hear(incoming) else { continue };
//!     // Serve it. For a call, an invoker over `clients.during(call)` reaches the client of that call and nobody else.
//! }
//! ```
//!
//! **There are two ways to ask a client of 2026-07-28.** With [`Clients::during`] the tool waits in this process until the client is back. With
//! [`Clients::run_again`] it ends, and runs once more when the client is back, here or elsewhere ([`crate::runs`]). The program chooses for each
//! tool.
//!
//! It needs no runtime. No server and no waker is called while its state is locked, because both can call back.
use crate::{Longest, Notice, Notify, runs::Place};
use mcp_streamable_http::{
    Era, Millis,
    message::{Id, Kind, Message},
    rounds::Round,
    server::{CallId, Declared, Incoming, Server, Undeliverable},
};
use openbindings::{JsonObject, JsonValue};
use openbindings_invocation::Context;
use openbindings_mcp::{
    ask::Offers,
    common::Common,
    data::Server as Source,
    link::{
        Asked, Connector, Declined, Exchange, Failure, Joined, Link, Obstacle, Opened, Outgoing, Parting, Received,
        Serving, Supplied, Work,
    },
};
use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    future::{Future, pending, poll_fn, ready},
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
};

/// Work for the engine of the server, which runs it once and with its time.
pub type Turn<'a> = &'a mut dyn FnMut(&mut Server, Millis);
pub type Pause = Pin<Box<dyn Future<Output = ()> + Send>>;

/// All clients of one server. A server has one of these, because the keys of its questions would meet otherwise.
#[derive(Clone)]
pub struct Clients(Arc<Desk>);

struct Desk {
    way: Box<dyn Fn(Turn<'_>) + Send + Sync>,
    pause: Box<dyn Fn(Millis) -> Pause + Send + Sync>,
    longest: Longest,
    notify: Notify,
    backlog: AtomicUsize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The request ids of each 2025-11-25 session in which an invocation took part. They live as long as the session, because no id may be used
    /// twice in it.
    sessions: BTreeMap<String, Arc<Common>>,
    /// The invocations in these sessions.
    lines: BTreeMap<u64, Part>,
    /// The questions of 2026-07-28, with what became of each.
    questions: BTreeMap<(CallId, String), Wait>,
    /// The calls that somebody works for ([`During`]).
    calls: BTreeMap<CallId, Working>,
    last: u64,
}

#[derive(Default)]
struct Working {
    /// How many [`During`] there are.
    holders: usize,
    /// The client cancelled the call. Nothing is asked for it any more.
    cancelled: bool,
    /// How many questions there were, for their keys.
    asked: u64,
}

/// What waits for one invocation.
struct Part {
    session: String,
    /// The call for which this is done.
    call: Option<CallId>,
    inbox: VecDeque<(Received, usize)>,
    held: usize,
    /// Its requests that the client has not answered.
    asked: Vec<u64>,
    /// Nothing more comes: the session or the call is over, or more came than may wait.
    over: bool,
    /// It is only the last of these, and the session stands.
    behind: bool,
    waker: Option<Waker>,
}
impl Part {
    /// `true`: there was no room, and this part of the session is lost. One message is always taken.
    fn put(&mut self, received: Received, size: usize, most: usize) -> bool {
        if self.over {
            return false;
        }
        self.over = self.held > 0 && self.held.saturating_add(size) > most;
        self.behind = self.over;
        if !self.over {
            self.held += size;
            self.inbox.push_back((received, size));
        }
        self.over
    }
}

#[derive(Default)]
struct Wait {
    /// `Some(None)`: there will be no answer.
    outcome: Option<Option<JsonValue>>,
    waker: Option<Waker>,
}

/// The keys that belong to invocations begin so.
const KEY: &str = "invocation-";

impl Clients {
    /// `way` leads to the engine and performs what it gives out. With the native host it is
    /// `move |turn| handle.with(|server, now| turn(server, now))`. If the server is gone, it does nothing. `pause` completes after that time, such
    /// as the `sleep` of a runtime.
    ///
    /// `longest` is how long a request to a client may take, by its method. `None`: for ever. **A client can leave without a word, or be unable to
    /// read the question and say so without an id, and then only this limit ends the invocation. With `None` the question waits for ever**, so the
    /// program has to choose. `notify` gets [`Notice::Limited`], [`Notice::Unassigned`] and [`Notice::StrayError`], with the name of the session,
    /// and [`Notice::ClientsUnknown`] with an empty one. For a call of 2026-07-28, and for `max_sessions` and `max_sessions_each`, it is the name
    /// of the client as [`Server::asks_for`] says it, or empty.
    pub fn new(
        way: impl Fn(Turn<'_>) + Send + Sync + 'static,
        pause: impl Fn(Millis) -> Pause + Send + Sync + 'static,
        longest: Longest,
        notify: Notify,
    ) -> Self {
        let (way, pause) = (Box::new(way), Box::new(pause));
        Self(Arc::new(Desk {
            way,
            pause,
            longest,
            notify,
            backlog: AtomicUsize::new(16 << 20),
            state: Mutex::default(),
        }))
    }

    /// The most bytes of messages that may wait for one invocation while it is not read. 16 MiB until this is called. One message is always taken.
    /// An invocation that falls further behind ends as lost.
    pub fn set_backlog(&self, bytes: usize) {
        self.0.backlog.store(bytes, Ordering::Relaxed);
    }

    /// The exchange that this call belongs to. Under 2025-11-25 it is on the stream of the call as long as that is served, and afterwards on the
    /// stream that the client opened for other messages.
    pub fn during(&self, call: CallId) -> Client {
        // Before the server is asked, so that no cancellation is missed in between.
        let during = Arc::new(During::new(self.clone(), call));
        let session = self.with(|server, _| server.declared(call)).flatten().and_then(|declared| declared.session);
        Client { clients: self.clone(), during: Some(during), session, place: None }
    }

    /// A session of 2025-11-25, outside any call.
    pub fn in_session(&self, session: &str) -> Client {
        Client { clients: self.clone(), during: None, session: Some(session.to_owned()), place: None }
    }

    /// **Give everything here that arrives, in its order.** What comes back is for the program to serve. The answers to invocations do not come back.
    /// A request of the program itself in a session has a string as its id, because the numbers belong to the invocations.
    pub fn hear(&self, incoming: Incoming) -> Option<Incoming> {
        let most = self.0.backlog.load(Ordering::Relaxed);
        let mut state = self.state();
        let (mut woken, mut behind, mut told) = (Vec::new(), None, None);
        let rest = match incoming {
            Incoming::Response { session, id, message } => match id {
                Id::Integer(number) if state.sessions.contains_key(&session) => {
                    let number = u64::try_from(number).ok();
                    let is_theirs = |part: &&mut Part| {
                        part.session == session && number.is_some_and(|number| part.asked.contains(&number))
                    };
                    // Otherwise it is a late one, whose invocation has gone.
                    if let (Some(part), Some(number)) = (state.lines.values_mut().find(is_theirs), number) {
                        part.asked.retain(|asked| *asked != number);
                        let received = match read(&message) {
                            Some(message) => Received::message(message),
                            None => Received::Failed { on: Some(number), failure: Failure::Lost },
                        };
                        if part.put(received, message.text().len(), most) {
                            behind = Some(session);
                        }
                        woken.extend(part.waker.take());
                    }
                    None
                }
                id => Some(Incoming::Response { session, id, message }),
            },
            Incoming::Notification { version, session, message } => {
                let here = |part: &&mut Part| session.as_ref() == Some(&part.session);
                for part in state.lines.values_mut().filter(here) {
                    if let Some(told) = read(&message) {
                        if part.put(Received::message(told), message.text().len(), most) {
                            behind.clone_from(&session);
                        }
                        woken.extend(part.waker.take());
                    }
                }
                Some(Incoming::Notification { version, session, message })
            }
            Incoming::SessionEnded { session } => {
                state.sessions.remove(&session);
                for part in state.lines.values_mut().filter(|part| part.session == session) {
                    (part.over, part.behind) = (true, false);
                    part.asked.clear();
                    woken.extend(part.waker.take());
                }
                Some(Incoming::SessionEnded { session })
            }
            Incoming::Answered { call, key, answer } if key.starts_with(KEY) => {
                if let Some(wait) = state.questions.get_mut(&(call, key)) {
                    wait.outcome = Some(answer.and_then(|answer| JsonValue::parse(answer.as_bytes()).ok()));
                    woken.extend(wait.waker.take());
                }
                None
            }
            Incoming::Unassigned { session, open, message } => {
                told = Some((session.clone(), Notice::Unassigned { open }));
                Some(Incoming::Unassigned { session, open, message })
            }
            Incoming::ClientsUnknown => {
                told = Some((String::new(), Notice::ClientsUnknown));
                Some(Incoming::ClientsUnknown)
            }
            Incoming::Limited { setting, client } => {
                told = Some((client.clone().unwrap_or_default(), Notice::Limited { setting }));
                Some(Incoming::Limited { setting, client })
            }
            Incoming::Cancelled { call } => {
                if let Some(work) = state.calls.get_mut(&call) {
                    work.cancelled = true;
                }
                // What it was asked stays in `asked`, so that the client hears that nobody waits for it.
                for part in state.lines.values_mut().filter(|part| part.call == Some(call)) {
                    (part.over, part.behind) = (true, false);
                    woken.extend(part.waker.take());
                }
                for (_, wait) in state.questions.iter_mut().filter(|((asked, _), _)| *asked == call) {
                    wait.outcome.get_or_insert(None);
                    woken.extend(wait.waker.take());
                }
                Some(Incoming::Cancelled { call })
            }
            other @ (Incoming::Request { .. } | Incoming::Again { .. } | Incoming::Answered { .. }) => Some(other),
        };
        drop(state);
        woken.into_iter().for_each(Waker::wake);
        if let Some(session) = behind {
            (self.0.notify)(&session, &Notice::Limited { setting: "backlog" });
        }
        if let Some((name, notice)) = told {
            (self.0.notify)(&name, &notice);
        }
        rest
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None`: the server is gone.
    pub(crate) fn with<T>(&self, work: impl FnOnce(&mut Server, Millis) -> T) -> Option<T> {
        let (mut work, mut result) = (Some(work), None);
        (self.0.way)(&mut |server, now| {
            if let Some(work) = work.take() {
                result = Some(work(server, now));
            }
        });
        result
    }
}

/// The exchange with one client, for the connector of an invocation: alone, or as [`crate::HttpConnector::client`] for a program that also reaches
/// servers. **Whoever has this reaches that client and no other**, so the program gives it only to work that is done for that client. What a caller
/// writes into the `context` of an invocation has no influence on it.
#[derive(Clone)]
pub struct Client {
    clients: Clients,
    during: Option<Arc<During>>,
    session: Option<String>,
    /// For a tool that runs again: its round, and which question this is.
    place: Option<(Arc<Mutex<Round>>, String)>,
}

/// Somebody works for this call. As long as there is one of these, its cancellation is remembered.
pub(crate) struct During {
    clients: Clients,
    call: CallId,
}
impl During {
    fn new(clients: Clients, call: CallId) -> Self {
        clients.state().calls.entry(call).or_default().holders += 1;
        Self { clients, call }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.clients.state().calls.get(&self.call).is_some_and(|work| work.cancelled)
    }

    /// Tell the host, with the name of the client.
    pub(crate) fn tell(&self, notice: &Notice) {
        let name = self.clients.with(|server, _| server.asks_for(self.call).map(str::to_owned)).flatten();
        (self.clients.0.notify)(&name.unwrap_or_default(), notice);
    }
}
impl Drop for During {
    fn drop(&mut self) {
        let mut state = self.clients.state();
        if let Entry::Occupied(mut entry) = state.calls.entry(self.call) {
            entry.get_mut().holders -= 1;
            if entry.get().holders == 0 {
                entry.remove();
            }
        }
    }
}

impl Client {
    pub(crate) fn at(&self, place: Option<(Arc<Mutex<Round>>, String)>) -> Self {
        Self { place, ..self.clone() }
    }

    /// An error without an id that belongs to no request of this client.
    pub(crate) fn stray(&self, message: &JsonObject) {
        let notice = Notice::StrayError { message: message.to_json() };
        match (&self.session, &self.during) {
            (Some(session), _) => (self.clients.0.notify)(session, &notice),
            (None, Some(during)) => during.tell(&notice),
            (None, None) => {}
        }
    }

    /// What both sides declared, if anything can be asked now.
    fn declared(&self) -> Option<Declared> {
        let find = |server: &mut Server, _| {
            let during = self.during.as_ref().and_then(|during| server.declared(during.call));
            during.or_else(|| server.declared_in(self.session.as_deref()?))
        };
        self.clients.with(find).flatten()
    }

    pub(crate) fn open(&self) -> Option<Opened> {
        let Declared { era, session, client, own } = self.declared()?;
        let exchange = match (era, session, &self.during) {
            (Era::Legacy, Some(session), _) => Exchange::Session(self.enter(session)?),
            (Era::Modern, _, Some(during)) => Exchange::Serving(match self.place.clone() {
                Some((round, name)) => Box::new(Place { during: during.clone(), round, name }),
                None => Box::new(Asker(during.clone())),
            }),
            _ => return None,
        };
        let parsed = |text: Option<String>| JsonValue::parse(text?.as_bytes()).ok();
        Some(Opened { client: parsed(client), own: parsed(own), exchange })
    }

    /// Take part in the session. Nothing is sent.
    fn enter(&self, session: String) -> Option<Joined> {
        let mut state = self.clients.state();
        let call = self.during.as_ref().map(|during| during.call);
        // The session goes on, but this work was for a call that its client cancelled. The lock is held, so not `During::is_cancelled`.
        if call.and_then(|call| state.calls.get(&call)).is_some_and(|work| work.cancelled) {
            return None;
        }
        state.last += 1;
        let number = state.last;
        let common = state.sessions.entry(session.clone()).or_default().clone();
        let part = Part {
            session: session.clone(),
            call,
            inbox: VecDeque::new(),
            held: 0,
            asked: Vec::new(),
            over: false,
            behind: false,
            waker: None,
        };
        state.lines.insert(number, part);
        drop(state);
        let line = Line { clients: self.clients.clone(), during: self.during.clone(), session, number, last: None };
        // The end of the session may have been heard before this line was there. Dropping the line takes it away again.
        if self.clients.with(|server, _| server.declared_in(&line.session).is_none()) != Some(false) {
            self.clients.state().sessions.remove(&line.session);
            return None;
        }
        // The program answers what its client asks, and not this link. What it declared is `Opened::own`.
        Some(Joined { link: Box::new(line), common, offers: Offers::default() })
    }

    pub(crate) fn limit(&self, method: &str) -> Work<'static, ()> {
        match (self.clients.0.longest)(method) {
            Some(time) => (self.clients.0.pause)(time),
            None => Box::pin(pending()),
        }
    }
}

/// For a program that only serves clients. It reaches no server.
impl Connector for Client {
    fn can_ask(&self, _: &Source, _: &[&str], _: &[(String, String)]) -> Result<(), Obstacle> {
        Err(Obstacle::Client)
    }
    fn connect<'a>(&'a self, _: &'a Source, _: Supplied) -> Work<'a, Result<Box<dyn Link>, Declined>> {
        Box::pin(ready(Err(Declined)))
    }
    fn silence<'a>(&'a self, _: &'a Source) -> Work<'a, ()> {
        Box::pin(pending())
    }
    fn wait<'a>(&'a self, _: &'a Source, _: Option<u64>) -> Work<'a, ()> {
        Box::pin(pending())
    }
    fn client(&self, _: Option<&Context>) -> Option<Opened> {
        self.open()
    }
    fn client_limit<'a>(&'a self, method: &str) -> Work<'a, ()> {
        self.limit(method)
    }
    fn stray_error(&self, server: Option<&Source>, message: &JsonObject) {
        if server.is_none() {
            self.stray(message);
        }
    }
}

/// One invocation's part in a session of 2025-11-25.
struct Line {
    clients: Clients,
    during: Option<Arc<During>>,
    session: String,
    number: u64,
    /// What the kind wants to say at the end. A request that is still open is cancelled anyway.
    last: Option<Outgoing>,
}

impl Line {
    /// On the stream of the call while that is served, otherwise on the stream for other messages. **Not there when the call is served and its
    /// stream is gone**, because what is sent there should have nothing to do with a call that is open.
    fn say(&self, text: &str) -> Result<(), Failure> {
        let message = Message::parse(text).map_err(|_| Failure::NotSent)?;
        let id = match &message.kind {
            Kind::Request { id: Id::Integer(id), .. } => Some(u64::try_from(*id).map_err(|_| Failure::NotSent)?),
            Kind::Notification { .. } => None,
            _ => return Err(Failure::NotSent),
        };
        if let Some(id) = id {
            // Before it is sent, since the answer may be faster than this function.
            let mut state = self.clients.state();
            let part = state.lines.get_mut(&self.number).filter(|part| !part.over).ok_or(Failure::NotSent)?;
            part.asked.push(id);
        }
        let sent = self.clients.with(|server, now| {
            let during = self.during.as_ref().map(|during| match id {
                Some(_) => server.ask(now, during.call, text),
                None => server.notify(now, during.call, text),
            });
            match (during, id) {
                (Some(done), _) if done != Err(Undeliverable::Gone) => done,
                (_, Some(_)) => server.ask_session(now, &self.session, text),
                (_, None) => server.notify_session(now, &self.session, text),
            }
        });
        if sent == Some(Ok(())) {
            return Ok(());
        }
        if let (Some(id), Some(part)) = (id, self.clients.state().lines.get_mut(&self.number)) {
            part.asked.retain(|asked| *asked != id);
        }
        Err(Failure::NotSent)
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let part = self.clients.state().lines.remove(&self.number);
        // All that is open, whatever the kind says at the end.
        for id in part.into_iter().flat_map(|part| part.asked) {
            let _ = self.say(&Outgoing::giving_up(id).message);
        }
        if let Some(last) = self.last.take() {
            let _ = self.say(&last.message);
        }
    }
}

impl Link for Line {
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        if let (Some(id), Some(part)) = (outgoing.gives_up, self.clients.state().lines.get_mut(&self.number)) {
            // Otherwise the client would be told once more when this is dropped.
            part.asked.retain(|asked| *asked != id);
        }
        Box::pin(ready(self.say(&outgoing.message)))
    }

    fn receive(&mut self) -> Work<'_, Received> {
        Box::pin(poll_fn(|cx| {
            let mut state = self.clients.state();
            let Some(part) = state.lines.get_mut(&self.number) else { return Poll::Ready(Received::ENDED) };
            if let Some((received, size)) = part.inbox.pop_front() {
                part.held -= size;
                return Poll::Ready(received);
            }
            if part.over {
                return Poll::Ready(if part.behind { Received::Behind } else { Received::ENDED });
            }
            part.waker = Some(cx.waker().clone());
            Poll::Pending
        }))
    }

    fn on_drop(&mut self, parting: Option<Parting>) {
        let mut parting = parting;
        // A client asks the program and never this link, so there are no replies.
        while let Some(Parting::AnswerFirst(_, rest)) = parting {
            parting = rest.map(|rest| *rest);
        }
        self.last = match parting {
            Some(Parting::Send(last) | Parting::CancelAndSend(_, last)) => Some(last),
            // The kind makes no tasks at a client, and the session is the client's.
            Some(Parting::Cancel(_) | Parting::AfterAnswer(_) | Parting::AnswerFirst(..) | Parting::Leave) | None => {
                None
            }
        };
    }
}

/// A call of 2026-07-28 whose tool waits.
struct Asker(Arc<During>);

impl Serving for Asker {
    fn ask(&mut self, method: &str, params: &JsonValue) -> Work<'_, Asked> {
        let (method, params) = (method.to_owned(), params.text().into_owned());
        Box::pin(async move {
            let During { clients, call } = &*self.0;
            let waiting = Waiting::new(clients.clone(), *call);
            let key = &waiting.place.1;
            let setting = match clients.with(|server, now| server.ask_input(now, *call, key, &method, &params)) {
                Some(Ok(())) => return waiting.outcome().await.map_or(Asked::Over, Asked::Answered),
                Some(Err(Undeliverable::TooMany)) => "max_asking",
                Some(Err(Undeliverable::TooManyOfClient)) => "max_asking_each",
                _ => return Asked::Over,
            };
            self.0.tell(&Notice::Limited { setting });
            Asked::Over
        })
    }
}

/// A question that somebody waits for.
struct Waiting {
    clients: Clients,
    place: (CallId, String),
}
impl Waiting {
    fn new(clients: Clients, call: CallId) -> Self {
        let mut state = clients.state();
        // Counted for each call, so that no client sees how much others are asked.
        let work = state.calls.entry(call).or_default();
        work.asked += 1;
        let place = (call, format!("{KEY}{}", work.asked));
        state.questions.insert(place.clone(), Wait::default());
        drop(state);
        Self { clients, place }
    }

    async fn outcome(&self) -> Option<JsonValue> {
        poll_fn(|cx| {
            let mut state = self.clients.state();
            let Some(wait) = state.questions.get_mut(&self.place) else { return Poll::Ready(None) };
            match wait.outcome.take() {
                Some(outcome) => {
                    // Read once, and the drop has nothing to withdraw.
                    wait.outcome = Some(None);
                    Poll::Ready(outcome)
                }
                None => {
                    wait.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}
impl Drop for Waiting {
    fn drop(&mut self) {
        let wait = self.clients.state().questions.remove(&self.place);
        if wait.is_some_and(|wait| wait.outcome.is_none()) {
            let (call, key) = &self.place;
            self.clients.with(|server, _| server.withdraw_input(*call, key));
        }
    }
}

fn read(message: &Message) -> Option<JsonValue> {
    JsonValue::parse(message.text().as_bytes()).ok()
}
