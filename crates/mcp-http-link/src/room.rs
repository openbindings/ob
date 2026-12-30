//! One client of the engine and the invocations that use it. A link of its own has a room for itself. In a shared session
//! several links have parts in one room.
use crate::{
    Authorize, Decision, HttpConnector, Notice, Notify, Sessions, Waits, challenges_of, failure, limit_of, number,
    options, read, rekey, retire,
};
use mcp_streamable_http::{
    Millis,
    address::{Address, written},
    auth::Challenge,
    client::{Delivery, ExchangeId, Held, Options, Policy, Sent, Visit, unusable},
    host::{Deliveries, HttpClient, Reach, Timer},
    message::{Id, Kind, Message},
};
use openbindings_mcp::{
    agree::{is_accepted, opens_session, wants_authorization},
    data::Server,
    link::{self, Asks, Awaited, Declined, Demand, NotUsed, Outgoing, Parting, Received, Stage, asks_again},
};
use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    future::{poll_fn, ready},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll, Wake, Waker},
};

pub(crate) struct Room {
    reach: Reach,
    client: HttpClient,
    /// Whether the engine opens a stream for messages outside a request.
    listens: bool,
    shared: bool,
    /// The most bytes of messages that wait in one part.
    backlog: usize,
    /// How long the answer to a withdrawal is awaited, for whoever comes after it.
    withdraw: Millis,
    /// The address of the server, for `notify`.
    url: String,
    /// Its origin.
    home: String,
    notify: Notify,
    /// Who decides about new authorization for what belongs to the shared session itself.
    authorize: Option<Authorize>,
    /// How often they are asked for that, see [`HttpConnector::most_asked_between`].
    most_asked_between: Option<usize>,
    /// The other origins that redirects led to, until the host is told.
    strayed: Arc<Mutex<Vec<String>>>,
    /// The answers to the server that have no outcome yet, each with the place of its link. Somebody needs them after this room as well.
    answers: Answers,
    /// No client and no line is used or dropped while this is locked, because the engine calls back.
    state: Mutex<State>,
}

/// The stream for messages outside a request.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ear {
    /// There is none yet, or none for good.
    #[default]
    Deaf,
    Opening,
    Open,
    /// It waits for new authorization.
    Paused,
    /// There is none, and the engine begins another session because of that.
    Again,
}

/// What became of a message that this client sent.
enum Word {
    Over {
        /// The status with which the server took it.
        outcome: Result<u16, link::Failure>,
        redirected: bool,
        /// Whoever took it does not have the session.
        stranger: bool,
    },
    /// The server wants new authorization for it.
    Paused(Refusal),
}

/// The server wants new authorization for a message, for the `attempt`th time since that one last brought something. The engine counts.
struct Refusal {
    status: u16,
    challenges: Vec<link::Challenge>,
    attempt: usize,
}

/// The client was closed meanwhile.
const GONE: Word = Word::Over { outcome: Err(link::Failure::Lost), redirected: false, stranger: false };

/// The question to the host for what belongs to no invocation of a shared session. The links of the session drive it, whichever are there.
#[derive(Default)]
enum Asking {
    #[default]
    No,
    Due(Demand),
    Open(Decision),
    /// A link is at it.
    Driven,
}

#[derive(Default)]
struct State {
    parts: BTreeMap<u64, Part>,
    last: u64,
    ear: Ear,
    /// How many wait for the outcome of a notification, and the outcomes. Nothing is kept for nobody.
    posting: usize,
    posted: BTreeMap<ExchangeId, Word>,
    /// Messages of links whose outcome nobody awaits, but which may have to be sent again.
    sent: BTreeMap<ExchangeId, Told>,
    /// What waits for new authorization and belongs to no invocation of a shared session, and the question about it.
    keeps: Vec<Held>,
    asking: Asking,
    /// How often the host was asked for the session itself since an invocation entered it.
    asked: usize,
    /// There will be no new authorization for these. The engine hears it once this is not locked.
    hopeless: Vec<Held>,
    /// The server ended the session.
    lost: bool,
    /// The client is closed.
    over: bool,
    /// Links whose caller has gone, but which are not done yet. Each holds this room.
    leaving: Vec<Leaving>,
    /// Ends the session if nobody comes.
    retiring: Option<Timer>,
    /// `resources/subscribe` and `resources/unsubscribe` that were given to a link and are not over, in that order, each with its
    /// address. Every message has a connection of its own, so without this two could change places.
    turns: Vec<(Ticket, String)>,
    tickets: Ticket,
    /// Withdrawals on their way, whose answer matters only to those who come after.
    withdrawing: BTreeMap<Id, Withdrawing>,
    /// Timers that are not needed any more. Dropping one calls the host, so that is not done while this is locked.
    spent: Vec<Timer>,
    /// For the host, once this is not locked.
    notices: Vec<Notice>,
}

/// Whose message it is.
struct Told {
    /// The place of its link.
    place: u64,
    /// The link hears that the server took it ([`Outgoing::mark`]).
    mark: Option<u64>,
    /// It may begin whatever the link is dropped with: it gives a request up that had begun, or opens the session for every link.
    always: bool,
    /// An answer to the server, as long as it may have to be held back ([`Outgoing::withdraws`]).
    answer: Option<Outgoing>,
}

type Ticket = u64;

type Answers = Arc<Mutex<BTreeMap<ExchangeId, u64>>>;

/// The link of this answer, once it has an outcome.
fn answered(answers: &Answers, post: ExchangeId) -> Option<u64> {
    answers.lock().unwrap_or_else(PoisonError::into_inner).remove(&post)
}

/// What the host hears of an answer that the server did not take.
fn untaken(outcome: &Result<u16, link::Failure>, stranger: bool) -> Option<Notice> {
    let status = match outcome {
        Ok(status) if !stranger && is_accepted(*status) => return None,
        Ok(status)
        | Err(
            link::Failure::Status(status)
            | link::Failure::Unauthorized { status, .. }
            | link::Failure::Redirected { status, .. },
        ) => Some(*status),
        Err(_) => None,
    };
    Some(Notice::UntakenAnswer { status })
}

struct Withdrawing {
    ticket: Ticket,
    timer: Option<Timer>,
}

/// The last message of a link, and its turn if it has to wait for one.
struct Last {
    outgoing: Outgoing,
    ticket: Option<Ticket>,
}

impl Last {
    /// It takes the turn over.
    fn new(outgoing: Outgoing, turn: Option<Turn>) -> Self {
        Self { outgoing, ticket: turn.and_then(|mut turn| turn.ticket.take()) }
    }
}

/// A link that goes on without its caller. It is handled where deliveries come in, so nothing has to run for it.
struct Leaving {
    line: Line,
    awaits: Awaits,
    /// The outcome of a notification is kept as long as this is there.
    _posting: Option<Posting>,
    /// Ends the wait.
    _timer: Option<Timer>,
}

enum Awaits {
    /// The answer to a call, which may bring the handle of a task.
    Answer(Awaited),
    /// The server's word on the cancellation of a request. Its turn, if it had one, ends then, and the last message can go.
    Accepted { notice: ExchangeId, cancelled: Option<Ticket>, last: Option<Last> },
    /// The turn of the last message.
    Turn(Last),
}

impl State {
    /// What the links that are leaving have to say now, and those that are done.
    fn leave(&mut self) -> (Vec<Last>, Vec<Leaving>) {
        let (mut told, mut done) = (Vec::new(), Vec::new());
        loop {
            let turns = self.turns.len();
            for mut leaving in std::mem::take(&mut self.leaving) {
                match self.goes(&mut leaving, &mut told) {
                    true => done.push(leaving),
                    false => self.leaving.push(leaving),
                }
            }
            // The end of a turn can be the beginning of another one.
            if self.turns.len() == turns {
                return (told, done);
            }
        }
    }

    fn turn(&mut self, address: String) -> Ticket {
        self.tickets += 1;
        self.turns.push((self.tickets, address));
        self.tickets
    }

    /// Whether a request with this turn need not wait any longer.
    fn may_go(&self, ticket: Ticket) -> bool {
        // Then the engine refuses it, and nobody waits for nothing.
        self.over || self.lost || self.reached(ticket)
    }

    /// Whether everything that came earlier for the same address is over.
    fn reached(&self, ticket: Ticket) -> bool {
        let Some(place) = self.turns.iter().position(|(other, _)| *other == ticket) else { return true };
        let (earlier, address) = (&self.turns[..place], &self.turns[place].1);
        !earlier.iter().any(|(_, other)| other == address)
    }

    fn end(&mut self, ticket: Option<Ticket>) {
        self.turns.retain(|(other, _)| Some(*other) != ticket);
    }

    /// Nothing will be said about this withdrawal any more, or nobody waits for it.
    fn withdrawn(&mut self, id: &Id) {
        if let Some(Withdrawing { ticket, timer }) = self.withdrawing.remove(id) {
            self.end(Some(ticket));
            self.spent.extend(timer);
        }
    }

    fn goes(&mut self, leaving: &mut Leaving, told: &mut Vec<Last>) -> bool {
        if let Awaits::Accepted { notice, cancelled, last } = &mut leaving.awaits {
            match self.posted.remove(notice) {
                None => return self.over,
                // Nobody is asked for a caller who has left.
                Some(Word::Paused(_)) => self.hopeless.push(Held::Post(*notice)),
                Some(Word::Over { .. }) => {}
            }
            let (cancelled, last) = (cancelled.take(), last.take());
            self.end(cancelled);
            let Some(last) = last else { return true };
            leaving.awaits = Awaits::Turn(last);
        }
        match &mut leaving.awaits {
            Awaits::Accepted { .. } => self.over,
            Awaits::Turn(Last { ticket, .. }) if self.over || self.lost => {
                self.end(ticket.take());
                true
            }
            Awaits::Turn(last) => {
                let reached = last.ticket.is_none_or(|ticket| self.reached(ticket));
                if reached {
                    told.push(Last { outgoing: last.outgoing.clone(), ticket: last.ticket });
                }
                reached
            }
            Awaits::Answer(awaited) => {
                let Some(part) = self.parts.get_mut(&leaving.line.place) else { return true };
                while let Some(Kept { received, .. }) = part.take() {
                    let message = match received {
                        Received::Message { message, .. } => message,
                        Received::Failed { on: None, .. } => return true,
                        Received::Failed { .. }
                        | Received::Finished { .. }
                        | Received::Behind
                        | Received::Idle
                        | Received::Paused { .. }
                        | Received::Taken(_) => continue,
                    };
                    let heard = awaited.hear(&message);
                    told.extend(heard.reply.map(|outgoing| Last { outgoing, ticket: None }));
                    if heard.over {
                        return true;
                    }
                }
                self.over || part.cut || part.asked.is_empty()
            }
        }
    }

    /// What became of a message of a link. **Only one status says that the server took it**, see [`is_accepted`]. And it has to come from
    /// an origin that has the session.
    fn taken(
        &mut self,
        Told { place, mark, .. }: Told,
        outcome: Result<u16, link::Failure>,
        stranger: bool,
        most: usize,
    ) {
        let part = self.parts.get_mut(&place).filter(|_| !stranger);
        if let (Some(mark), Ok(true), Some(part)) = (mark, outcome.map(is_accepted), part) {
            part.put(Kept::of(Received::Taken(mark)), most);
        }
    }

    /// An answer of the link at `place` has this outcome. Once that one has gone, only the host can hear that nobody took it.
    fn answer_ended(&mut self, place: u64, outcome: &Result<u16, link::Failure>, stranger: bool) {
        let gone = self.parts.get(&place).is_none_or(|part| part.gone);
        self.notices.extend(untaken(outcome, stranger).filter(|_| gone));
    }

    /// This waits for new authorization, and the link at `place` is told. When its caller has left, nobody is asked.
    fn wait(&mut self, place: Option<u64>, what: Held, refusal: Refusal, most: usize) {
        let there = place.filter(|place| !self.leaving.iter().any(|leaving| leaving.line.place == *place));
        let Some(part) = there.and_then(|place| self.parts.get_mut(&place)) else { return self.hopeless.push(what) };
        part.waiting.push(what);
        let Refusal { status, challenges, attempt } = refusal;
        part.put(Kept::of(Received::Paused { status, challenges, attempt }), most);
    }
}

/// One thing that waits to be received.
struct Kept {
    received: Received,
    size: usize,
    /// The origin that sent it, if that is not the server's own.
    origin: Option<String>,
    /// A redirect came before it, also within one origin.
    redirected: bool,
}
impl Kept {
    /// What is no message.
    fn of(received: Received) -> Self {
        Self { received, size: 0, origin: None, redirected: false }
    }
}

/// What belongs to one link.
#[derive(Default)]
struct Part {
    /// Answers that had not begun when the work was taken back. They go when the link is dropped with [`Parting::Leave`], and otherwise never.
    held_back: Vec<Outgoing>,
    inbox: VecDeque<Kept>,
    held: usize,
    /// More came than may wait. The rest is lost, and so is this part of the session. No request is sent any more, unless it undoes something.
    cut: bool,
    /// Its link said [`Received::Idle`] and has not begun anything since, so nobody reads. What others are told is not kept for it.
    rests: bool,
    /// Its caller has gone, and it says its last words.
    gone: bool,
    /// The requests that wait for their answer.
    asked: BTreeMap<Id, Asked>,
    /// What waits until the host has decided about new authorization.
    waiting: Vec<Held>,
    waker: Option<Waker>,
}
/// A request that waits for its answer.
#[derive(Clone, Copy)]
struct Asked {
    /// Its turn, if it has one.
    ticket: Option<Ticket>,
    /// It goes on when its link is dropped ([`Outgoing::withdraws`]).
    withdraws: bool,
}

impl Part {
    /// `true`: this was the first that found no room.
    fn put(&mut self, kept: Kept, most: usize) -> bool {
        let (size, before) = (kept.size, self.cut);
        // One message is always taken, because the engine limits its size already. What takes no room is never too much, and does not make a
        // message the second one.
        self.cut |= size > 0 && self.held > 0 && self.held.saturating_add(size) > most;
        // What the server took stays taken, whatever else is lost.
        if !self.cut || matches!(kept.received, Received::Taken(_)) {
            self.held += size;
            self.inbox.push_back(kept);
        }
        self.cut && !before
    }

    fn take(&mut self) -> Option<Kept> {
        let kept = self.inbox.pop_front()?;
        self.held -= kept.size;
        Some(kept)
    }
}

impl Room {
    fn open(
        connector: &HttpConnector,
        url: &str,
        context: Vec<(String, String)>,
        shared: bool,
    ) -> Result<(Arc<Self>, Deliveries), Declined> {
        let mut config = connector.config.clone();
        config.fields.extend(context);
        let (listens, reach) = (config.listen, connector.reach.clone());
        let strayed = Arc::default();
        let home = Address::parse(url).ok_or(Declined)?.origin();
        config.policy = Some(watch(connector, &home, &strayed));
        let (client, deliveries) = reach.client(url, config, connector.settings(shared)).map_err(|_| Declined)?;
        let (backlog, withdraw) = (connector.backlog, connector.waits.withdraw);
        let (url, notify, state) = (url.to_owned(), connector.notify.clone(), Mutex::default());
        let (authorize, most_asked_between) = (connector.authorize.clone(), connector.most_asked_between);
        let room = Self {
            reach,
            client,
            listens,
            shared,
            backlog,
            withdraw,
            url,
            home,
            notify,
            authorize,
            most_asked_between,
            strayed,
            answers: Arc::default(),
            state,
        };
        Ok((Arc::new(room), deliveries))
    }

    /// A room for one link, which reads the deliveries.
    pub(crate) fn own(
        connector: &HttpConnector,
        url: &str,
        context: Vec<(String, String)>,
    ) -> Result<(Arc<Self>, Deliveries), Declined> {
        Self::open(connector, url, context, false)
    }

    /// A room for several links. It reads for all of them, also while no invocation runs.
    pub(crate) fn shared(
        connector: &HttpConnector,
        url: &str,
        context: Vec<(String, String)>,
    ) -> Result<Arc<Self>, Declined> {
        let (room, deliveries) = Self::open(connector, url, context, true)?;
        room.serve(deliveries);
        Ok(room)
    }

    /// Sort what comes in as soon as it is there. This does not keep the room.
    fn serve(self: &Arc<Self>, deliveries: Deliveries) {
        let (room, late) = (Arc::downgrade(self), self.late());
        deliveries.serve(move |delivery| match room.upgrade() {
            Some(room) => room.sort(delivery),
            None => late(delivery),
        });
    }

    /// For what still comes when nobody uses the session any more. The host hears that the DELETE ended nothing, and that an answer was not
    /// taken.
    fn late(&self) -> impl Fn(Option<Delivery>) + Send + 'static + use<> {
        let (notify, url, answers) = (self.notify.clone(), self.url.clone(), self.answers.clone());
        move |delivery| {
            let notice = match delivery {
                Some(Delivery::NotEnded { status, origin }) => Some(Notice::NotEnded { status, origin }),
                Some(Delivery::Posted { post, outcome, stranger, .. }) => {
                    answered(&answers, post).and_then(|_| untaken(&outcome.map_err(failure), stranger))
                }
                _ => None,
            };
            if let Some(notice) = notice {
                notify(&url, &notice);
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a later invocation needs another session.
    pub(crate) fn finished(&self) -> bool {
        let state = self.state();
        state.lost || state.over
    }

    /// Whether no link is here, and none has come after the `last` one.
    pub(crate) fn unused_since(&self, last: u64) -> bool {
        let state = self.state();
        state.parts.is_empty() && state.last == last
    }

    /// Hand a delivery to whom it concerns. It never waits, so nothing can be lost between reading and handing over. `None` is the
    /// end. What a server asks comes here only when the host answers it. Otherwise the engine does ([`HttpConnector::settings`]).
    fn sort(self: &Arc<Self>, delivery: Option<Delivery>) {
        let mut state = self.state();
        let Some(delivery) = delivery else {
            state.over = true;
            return self.settled(state);
        };
        match delivery {
            Delivery::Answer { id, message, status, from, redirected, .. } => {
                let on = number(&id);
                let received = match read(&message) {
                    Some(message) => Received::Message { message, on, status: Some(status) },
                    None => Received::Failed { on, failure: link::Failure::Lost },
                };
                let kept = Kept { received, size: message.text().len(), origin: self.other(&from), redirected };
                self.settle(&mut state, &id, kept);
            }
            Delivery::Ended { id, message, redirected, .. } => {
                let received = match (number(&id), read(&message)) {
                    (Some(on), Some(message)) => Received::Finished { on, message },
                    (on, _) => Received::Failed { on, failure: link::Failure::Lost },
                };
                let kept = Kept { received, size: message.text().len(), origin: None, redirected };
                self.settle(&mut state, &id, kept);
            }
            Delivery::Failed { id, failure: why, redirected, .. } => {
                state.notices.extend(limit_of(&why).map(|setting| Notice::Limited { setting }));
                let received = Received::Failed { on: number(&id), failure: failure(why) };
                self.settle(&mut state, &id, Kept { redirected, ..Kept::of(received) });
            }
            Delivery::Paused { what, attempt, status, challenges, .. } => {
                self.paused(&mut state, what, attempt, status, challenges);
            }
            Delivery::Message { message, on, status, from, redirected } => {
                let size = message.text().len();
                if let Some(message) = read(&message) {
                    let (on, origin) = (on.as_ref().and_then(number), self.other(&from));
                    let mut cut = false;
                    for part in state.parts.values_mut().filter(|part| !part.rests) {
                        let received = Received::Message { message: message.clone(), on, status: Some(status) };
                        cut |= part.put(Kept { received, size, origin: origin.clone(), redirected }, self.backlog);
                    }
                    state.notices.extend(cut.then_some(Notice::Limited { setting: "backlog" }));
                }
            }
            Delivery::Posted { post, outcome, redirected, stranger } => {
                let outcome = outcome.map_err(failure);
                if let Some(place) = answered(&self.answers, post) {
                    state.answer_ended(place, &outcome, stranger);
                }
                match state.sent.remove(&post) {
                    Some(told) => state.taken(told, outcome, stranger, self.backlog),
                    None if state.posting > 0 => {
                        state.posted.insert(post, Word::Over { outcome, redirected, stranger });
                    }
                    None => {}
                }
            }
            Delivery::Limited { setting } => state.notices.push(Notice::Limited { setting }),
            Delivery::Listening { gap } => {
                state.ear = Ear::Open;
                state.notices.extend(gap.then_some(Notice::Gap));
            }
            Delivery::SessionDoubtful { refusals } => state.notices.push(Notice::SessionDoubtful { refusals }),
            Delivery::Withheld { origin, .. } => {
                state.notices.push(Notice::Withheld { origin: written(&origin).to_owned() })
            }
            Delivery::NotListening { .. } => state.ear = Ear::Deaf,
            Delivery::Reopening => state.ear = Ear::Again,
            Delivery::Reopened => {
                state.ear = Ear::Deaf;
                state.notices.push(Notice::NoStream);
            }
            Delivery::NotEnded { status, origin } => state.notices.push(Notice::NotEnded { status, origin }),
            Delivery::SessionLost => {
                state.ear = Ear::Deaf;
                state.lost = true;
            }
            Delivery::Closed { .. } => state.over = true,
            // MCP allows no answers on the stream for other messages, so it is for none, whatever is open.
            Delivery::Dropped { text, .. } if is_stray(&text) => {
                state.notices.push(Notice::StrayError { message: text })
            }
            // The first message after it shows what this means. See `failure`.
            Delivery::SessionUnseen | Delivery::Dropped { .. } => {}
        }
        self.settled(state);
    }

    /// The server wants new authorization for this. An invocation asks for its own messages. What belongs to none of those in a
    /// shared session is asked for here.
    fn paused(&self, state: &mut State, what: Held, attempt: u32, status: u16, challenges: Vec<Challenge>) {
        if what == Held::Listen {
            state.ear = Ear::Paused;
        }
        let challenges = challenges_of(challenges);
        let asks = wants_authorization(status, &challenges);
        let attempt = usize::try_from(attempt).unwrap_or(usize::MAX);
        let refusal = Refusal { status, challenges, attempt };
        let place = match &what {
            Held::Call(id) => state.parts.iter().find(|(_, part)| part.asked.contains_key(id)).map(|(place, _)| *place),
            Held::Post(post) => match state.sent.get(post) {
                Some(told) => Some(told.place),
                // Whoever sent it is about to ask.
                None if state.posting > 0 => {
                    state.posted.insert(*post, Word::Paused(refusal));
                    return;
                }
                None => None,
            },
            Held::Listen | Held::Reply(_) if self.shared => {
                if self.authorize.is_none() || !asks {
                    return state.hopeless.push(what);
                }
                // It can join a question that is open.
                let is_served = !matches!(state.asking, Asking::No);
                let asks = asks_again(attempt, state.asked, self.most_asked_between, is_served);
                if let Asks::Enough(limit) = asks {
                    let asked = state.asked;
                    state.notices.push(Notice::AskedEnough { method: None, status, asked, limit });
                    return state.hopeless.push(what);
                }
                state.keeps.push(what);
                if asks == Asks::Now {
                    state.asked += 1;
                    // It is about no request of an invocation, so it has no method.
                    let (method, subject, stage, asked) = (None, None, Stage::Taken, state.asked);
                    let Refusal { status, challenges, attempt } = refusal;
                    state.asking = Asking::Due(Demand { status, challenges, method, subject, stage, attempt, asked });
                }
                return;
            }
            Held::Listen | Held::Reply(_) => state.parts.keys().next().copied(),
        };
        state.wait(place, what, refusal, self.backlog);
    }

    /// Go on with the question about what belongs to the session itself, if there is one. What the host decided, when it has.
    fn ask(self: &Arc<Self>) -> Option<link::Fields> {
        let mut state = self.state();
        let mut open: Decision = match std::mem::replace(&mut state.asking, Asking::Driven) {
            Asking::Open(open) => {
                drop(state);
                open
            }
            Asking::Due(demand) => {
                drop(state);
                let server = Server::Url(self.url.clone());
                match &self.authorize {
                    Some(authorize) => authorize(&server, demand),
                    None => Box::pin(ready(None)),
                }
            }
            other => {
                state.asking = other;
                return None;
            }
        };
        // It wakes whichever links are there then, because this one may have gone.
        let bell = Waker::from(Arc::new(Bell(Arc::downgrade(self))));
        let decided = open.as_mut().poll(&mut Context::from_waker(&bell));
        let mut state = self.state();
        state.asking = Asking::No;
        // With new authorization from elsewhere nothing waits any more.
        if decided.is_pending() && !state.keeps.is_empty() {
            state.asking = Asking::Open(open);
            return None;
        }
        let Poll::Ready(None) = decided else {
            drop(state);
            return match decided {
                Poll::Ready(fields) => fields,
                Poll::Pending => None,
            };
        };
        let keeps = std::mem::take(&mut state.keeps);
        state.hopeless.extend(keeps);
        self.settled(state);
        None
    }

    /// New fields for the whole session. Everything that waits goes on. `Err`: some cannot be used, and nothing has changed.
    fn renew(&self, fields: link::Fields) -> Result<(), NotUsed> {
        let members: Vec<String> = unusable(&fields).map(str::to_owned).collect();
        if !members.is_empty() {
            return Err(NotUsed { members });
        }
        let mut state = self.state();
        let mut held = std::mem::take(&mut state.keeps);
        held.extend(state.parts.values_mut().flat_map(|part| std::mem::take(&mut part.waiting)));
        // The host's work is dropped without the lock. When a link is at it, that one finds that nothing waits.
        let driven = matches!(state.asking, Asking::Driven);
        let unneeded = (!driven).then(|| std::mem::take(&mut state.asking));
        drop(state);
        drop(unneeded);
        // Otherwise the client is closed, and everything ends with it.
        if self.client.renew(fields).is_err() {
            for what in &held {
                self.client.give_up(what);
            }
        }
        Ok(())
    }

    /// There is no authorization for what belongs to the session itself.
    fn unusable(self: &Arc<Self>, members: Vec<String>) {
        let mut state = self.state();
        let keeps = std::mem::take(&mut state.keeps);
        state.hopeless.extend(keeps);
        state.notices.push(Notice::Unusable { fields: members });
        self.settled(state);
    }

    /// Do what follows from a change, without the lock.
    fn settled(self: &Arc<Self>, mut state: MutexGuard<'_, State>) {
        let (told, done) = state.leave();
        let spent = std::mem::take(&mut state.spent);
        let notices = std::mem::take(&mut state.notices);
        let hopeless = std::mem::take(&mut state.hopeless);
        let wakers: Vec<Waker> = state.parts.values_mut().filter_map(|part| part.waker.take()).collect();
        drop(state);
        drop(spent);
        self.tell_origins();
        notices.iter().for_each(|notice| (self.notify)(&self.url, notice));
        wakers.into_iter().for_each(Waker::wake);
        for what in &hopeless {
            self.client.give_up(what);
        }
        for last in told {
            self.tell(last);
        }
        // Only now, because the last link may close the client.
        drop(done);
    }

    /// The origin of this address, if it is not the server's.
    fn other(&self, from: &Address) -> Option<String> {
        (from.origin() != self.home).then(|| from.server())
    }

    /// Not in the engine's own call about a redirect, because the host may answer a notice by using this connector.
    fn tell_origins(&self) {
        let strayed = std::mem::take(&mut *self.strayed.lock().unwrap_or_else(PoisonError::into_inner));
        for origin in strayed {
            (self.notify)(&self.url, &Notice::OtherOrigin { origin });
        }
    }

    /// The end of a request goes to the part that sent it, and to nobody when that one left.
    fn settle(&self, state: &mut State, id: &Id, kept: Kept) {
        let Some(part) = state.parts.values_mut().find(|part| part.asked.contains_key(id)) else {
            return state.withdrawn(id);
        };
        let ticket = part.asked.remove(id).and_then(|asked| asked.ticket);
        let cut = part.put(kept, self.backlog);
        state.notices.extend(cut.then_some(Notice::Limited { setting: "backlog" }));
        state.end(ticket);
    }

    /// Take back these messages of a link that await no answer. What has begun does not go anywhere again. The answers among what had not.
    fn take_out(&self, place: u64, which: impl Fn(ExchangeId, &Told) -> bool) -> Vec<Outgoing> {
        let posts: Vec<ExchangeId> = {
            let state = self.state();
            let these = state.sent.iter().filter(|(post, told)| told.place == place && which(**post, told));
            these.map(|(post, _)| *post).collect()
        };
        let mut answers = Vec::new();
        for post in posts {
            if self.client.take_back(&Held::Post(post)) {
                answered(&self.answers, post);
                answers.extend(self.state().sent.remove(&post).and_then(|told| told.answer));
            }
        }
        answers
    }

    /// The host hears that nobody took these answers. They have not left.
    fn unsaid(&self, answers: &[Outgoing]) {
        for _ in answers {
            (self.notify)(&self.url, &Notice::UntakenAnswer { status: None });
        }
    }

    /// Send something that a link says when its caller has gone. Nobody awaits its outcome, except those whose turn comes after it. It may still
    /// begin after the client was closed.
    fn tell(self: &Arc<Self>, Last { outgoing, ticket }: Last) {
        let id = ticket.and_then(|_| match Said::of(&outgoing) {
            Said::Request { id, .. } => Some(id),
            _ => None,
        });
        // Before it is sent, because the answer may be faster.
        if let (Some(id), Some(ticket)) = (&id, ticket) {
            self.state().withdrawing.insert(id.clone(), Withdrawing { ticket, timer: None });
        }
        let (message, options) = options(outgoing);
        let sent = self.client.send(message, Options { parting: true, ..options });
        let Some(id) = id else { return };
        if sent.is_err() {
            return self.withdrawn(&id);
        }
        let (room, own) = (Arc::downgrade(self), id.clone());
        let timer = self.reach.later(self.withdraw, move || {
            if let Some(room) = room.upgrade() {
                room.overdue(&own);
            }
        });
        let mut timer = Some(timer);
        if let Some(withdrawing) = self.state().withdrawing.get_mut(&id) {
            withdrawing.timer = timer.take();
        }
        // It was answered already.
        drop(timer);
    }

    fn withdrawn(self: &Arc<Self>, id: &Id) {
        let mut state = self.state();
        state.withdrawn(id);
        self.settled(state);
    }

    /// The server did not answer this withdrawal in time, and whoever comes next does not wait any longer.
    fn overdue(self: &Arc<Self>, id: &Id) {
        // It may keep the server from carrying the withdrawal out late.
        let _ = self.client.cancel(id, Some("time limit"));
        let mut state = self.state();
        let ticket = state.withdrawing.get(id).map(|withdrawing| withdrawing.ticket);
        let turn = state.turns.iter().find(|(other, _)| Some(*other) == ticket);
        let notice = turn.map(|(_, resource)| Notice::Unwithdrawn { resource: resource.clone() });
        state.notices.extend(notice);
        state.withdrawn(id);
        self.settled(state);
    }

    /// Whoever comes next for the same address may go.
    fn pass(self: &Arc<Self>, ticket: Ticket) {
        let mut state = self.state();
        state.end(Some(ticket));
        self.settled(state);
    }

    /// The time of a link that was leaving is up.
    fn let_go(self: &Arc<Self>, place: u64) {
        let mut state = self.state();
        let all = std::mem::take(&mut state.leaving);
        let (done, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|leaving| leaving.line.place == place);
        state.leaving = rest;
        drop(state);
        for mut leaving in done {
            let (cancelled, last) = match &mut leaving.awaits {
                Awaits::Answer(_) => (None, None),
                Awaits::Accepted { cancelled, last, .. } => (cancelled.take(), last.take()),
                // What came before it is a withdrawal too, or its cancellation: with another invocation that needs the address there
                // would be no withdrawal. So the order does not matter here, and the server has had its time.
                Awaits::Turn(last) => (None, Some(Last { outgoing: last.outgoing.clone(), ticket: last.ticket })),
            };
            if let Some(ticket) = cancelled {
                self.pass(ticket);
            }
            if let Some(last) = last {
                self.tell(last);
            }
        }
    }
}

/// Wakes every link of a session.
struct Bell(Weak<Room>);
impl Wake for Bell {
    fn wake(self: Arc<Self>) {
        let Some(room) = self.0.upgrade() else { return };
        let wakers: Vec<Waker> = room.state().parts.values_mut().filter_map(|part| part.waker.take()).collect();
        wakers.into_iter().for_each(Waker::wake);
    }
}

/// The host's own policy, and a note of every other origin that is asked.
fn watch(connector: &HttpConnector, home: &str, strayed: &Arc<Mutex<Vec<String>>>) -> Policy {
    let (own, home, strayed) = (connector.config.policy.clone(), home.to_owned(), strayed.clone());
    Policy(Arc::new(move |visit: &Visit<'_>| {
        let agreed = own.as_ref().is_none_or(|Policy(policy)| policy(visit));
        if let Some(to) = visit.to().filter(|to| agreed && to.origin() != home) {
            strayed.lock().unwrap_or_else(PoisonError::into_inner).push(to.server());
        }
        agreed
    }))
}

/// Whether this is an error that names no request.
fn is_stray(text: &str) -> bool {
    matches!(Message::parse(text), Ok(Message { kind: Kind::Error { id: None, .. }, .. }))
}

/// What a message of the kind is for a link. **[`Said::of`] is the one place that reads this out of the text**, except for what the
/// kind says beside the text: the request that a message gives up.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    /// With the address whose turn it has to wait for, if it has one.
    Request { id: Id, address: Option<String>, undoes: Undoes },
    /// To a request of the server.
    Answer,
    /// The kind awaits no answer to this request any more.
    GivesUp(Id),
    /// The session begins.
    Opens,
    /// Another notification, or something that the engine will refuse.
    Other,
}

/// Whether a request takes back what an earlier one began. Such a one leaves also when its answer finds no room, because it is wanted for what it
/// does and not for what it brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undoes {
    Nothing,
    Subscription,
    /// The kind says so ([`Outgoing::withdraws`]).
    Work,
}

impl Said {
    fn of(outgoing: &Outgoing) -> Self {
        if let Some(id) = outgoing.gives_up.and_then(|id| i64::try_from(id).ok()) {
            return Self::GivesUp(Id::from(id));
        }
        let Ok(message) = Message::parse(&outgoing.message) else { return Self::Other };
        match &message.kind {
            Kind::Request { id, method } => {
                let undoes = match method.as_str() {
                    "resources/unsubscribe" => Undoes::Subscription,
                    _ if outgoing.withdraws => Undoes::Work,
                    _ => Undoes::Nothing,
                };
                let turns = undoes == Undoes::Subscription || method == "resources/subscribe";
                let address = turns.then(|| message.string_at(&["params", "uri"]).ok().flatten()).flatten();
                Self::Request { id: id.clone(), address, undoes }
            }
            Kind::Success { .. } | Kind::Error { .. } => Self::Answer,
            Kind::Notification { method } => match method.as_str() {
                "notifications/initialized" => Self::Opens,
                _ => Self::Other,
            },
        }
    }
}

/// The address of a withdrawal.
pub(crate) fn withdraws(outgoing: &Outgoing) -> Option<String> {
    match Said::of(outgoing) {
        Said::Request { address, undoes: Undoes::Subscription, .. } => address,
        _ => None,
    }
}

/// A turn that ends when this is dropped, unless a request has taken it over.
pub(crate) struct Turn {
    room: Arc<Room>,
    ticket: Option<Ticket>,
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.take() {
            self.room.pass(ticket);
        }
    }
}

/// New authorization for a session. Later invocations find a shared one with the new credentials as well. `Err`: this transport cannot use
/// it, nothing was sent, and the session keeps what it had, for everybody.
fn take_over(room: &Arc<Room>, sessions: Option<&Weak<Sessions>>, fields: link::Fields) -> Result<(), NotUsed> {
    room.renew(fields.clone())?;
    // Another link may have waited for this only.
    room.settled(room.state());
    if let Some(sessions) = sessions {
        rekey(sessions, room, fields);
    }
    Ok(())
}

/// A request that waits for its turn. It leaves from [`Line::next`], so the link alone sends its messages and nobody can cancel one that
/// another thread is about to send.
struct Queued {
    id: Id,
    ticket: Ticket,
    outgoing: Outgoing,
    undoes: Undoes,
}

/// The wait for the outcome of a notification.
struct Posting(Arc<Room>);
impl Posting {
    fn new(room: &Arc<Room>) -> Self {
        room.state().posting += 1;
        Self(room.clone())
    }
}
impl Drop for Posting {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.posting -= 1;
        if state.posting > 0 {
            return;
        }
        // Whoever sent these has left, so nobody is asked.
        let refused = std::mem::take(&mut state.posted).into_iter();
        let refused: Vec<Held> =
            refused.filter(|(_, word)| matches!(word, Word::Paused(_))).map(|(post, _)| Held::Post(post)).collect();
        drop(state);
        for what in &refused {
            self.0.client.give_up(what);
        }
    }
}

/// A notification whose outcome somebody waits for. When this is dropped before, that one has gone.
struct Wanted(Option<(Arc<Room>, ExchangeId)>);
impl Drop for Wanted {
    fn drop(&mut self) {
        if let Some((room, post)) = self.0.take() {
            room.client.take_back(&Held::Post(post));
        }
    }
}

/// One link's part in a room.
pub(crate) struct Line {
    room: Arc<Room>,
    place: u64,
    /// The deliveries of a room that is not shared. They are read only while this link waits, so a caller that is behind
    /// holds up the server.
    own: Option<Deliveries>,
    waits: Waits,
    /// Which other origin sent what was received last.
    origin: Option<String>,
    /// Whether a redirect came before that.
    redirected: bool,
    /// Where a shared session is kept.
    sessions: Option<Weak<Sessions>>,
    /// How long it is kept without an invocation.
    idle: Option<Millis>,
    /// These wait for their turn. Each is in `asked` of the part already.
    queue: Vec<Queued>,
}

impl Drop for Line {
    fn drop(&mut self) {
        let (part, last) = {
            let mut state = self.room.state();
            state.sent.retain(|_, told| told.place != self.place);
            (state.parts.remove(&self.place), state.parts.is_empty().then_some(state.last))
        };
        let Part { asked, waiting, .. } = part.unwrap_or_default();
        // A call that waits is abandoned below.
        for what in waiting.iter().filter(|what| self.room.shared && matches!(what, Held::Post(_))) {
            self.room.client.give_up(what);
        }
        for (id, Asked { ticket, withdraws }) in asked {
            // Otherwise the engine would go on asking for answers that nobody reads. Without sharing the client ends anyway, and awaits what
            // withdraws something.
            if self.room.shared && !withdraws {
                let _ = self.room.client.abandon(&id);
            }
            if let Some(ticket) = ticket {
                self.room.pass(ticket);
            }
        }
        if let (Some(last), Some(sessions), Some(time)) = (last, self.sessions.take(), self.idle) {
            let room = Arc::downgrade(&self.room);
            let timer = self.room.reach.later(time, move || retire(&sessions, &room, last));
            let mut state = self.room.state();
            // Another link may have come and gone meanwhile, and then its timer counts.
            let current = state.last == last && state.parts.is_empty();
            let unused = if current { state.retiring.replace(timer) } else { Some(timer) };
            drop(state);
            drop(unused);
        }
        // Without sharing nobody reads the deliveries any more that would bring this up.
        self.room.tell_origins();
        if let Some(own) = self.own.take() {
            own.serve(self.room.late());
            self.room.client.close();
        }
    }
}

impl Line {
    pub(crate) fn new(
        room: Arc<Room>,
        own: Option<Deliveries>,
        waits: Waits,
        sessions: Option<Weak<Sessions>>,
        idle: Option<Millis>,
    ) -> Self {
        let place = {
            let mut state = room.state();
            state.last += 1;
            state.asked = 0;
            let place = state.last;
            state.parts.insert(place, Part::default());
            place
        };
        Self { room, place, own, waits, origin: None, redirected: false, sessions, idle, queue: Vec::new() }
    }

    /// Wait until `check` finds something. It has to find something once the client is closed. Dropping this work loses
    /// nothing: a delivery is sorted in the same step in which it is taken. The last argument of `check` says whether everything was sorted that
    /// is there already. In a shared session that is always so.
    async fn until<T>(&mut self, mut check: impl FnMut(&mut State, u64, bool) -> Option<T>) -> T {
        let Self { room, place, own, sessions, .. } = self;
        poll_fn(|cx| {
            let mut sorted = own.is_none();
            loop {
                let mut state = room.state();
                if let Some(found) = check(&mut state, *place, sorted) {
                    return Poll::Ready(found);
                }
                let Some(deliveries) = own.as_mut() else {
                    // Under the same lock as the check, so no message can come in between.
                    if let Some(part) = state.parts.get_mut(&*place) {
                        part.waker = Some(cx.waker().clone());
                    }
                    drop(state);
                    if let Some(fields) = room.ask()
                        && let Err(NotUsed { members }) = take_over(room, sessions.as_ref(), fields)
                    {
                        room.unusable(members);
                    }
                    return Poll::Pending;
                };
                drop(state);
                match deliveries.poll_recv(cx) {
                    Poll::Ready(delivery) => {
                        room.sort(delivery);
                        sorted = false;
                    }
                    Poll::Pending if sorted => return Poll::Pending,
                    // `check` has not heard yet that this was all.
                    Poll::Pending => sorted = true,
                }
            }
        })
        .await
    }

    /// Whether the server gave the session an id. A session that is not shared ends with this link. In a shared one the kind asks only whether a
    /// cursor from before can be good there.
    pub(crate) fn ends_session(&self) -> bool {
        self.room.client.session_id().is_some()
    }

    /// The caller has gone. What is sent from here on is for the server alone, and the host hears of an answer that is not taken.
    pub(crate) fn goes(&self) {
        if let Some(part) = self.room.state().parts.get_mut(&self.place) {
            part.gone = true;
        }
    }

    /// The link is dropped with this parting. What it was given and has not begun does not go any more, but for what [`link::Link::on_drop`] says.
    /// What has begun does not go anywhere again. Its requests end with it, or in [`Self::linger`].
    pub(crate) fn stops(&mut self, mut parting: Option<&Parting>) {
        let mut answers_first = false;
        while let Some(Parting::AnswerFirst(_, rest)) = parting {
            (parting, answers_first) = (rest.as_deref(), true);
        }
        let leaves = matches!(parting, Some(Parting::Leave));
        let answers = match parting {
            // The server may hold the handle back until it has its answer. For a call that never began none comes.
            Some(Parting::AfterAnswer(awaited)) => !self.takes_back(awaited.call()),
            // A session ends that had stayed for its tasks.
            None => answers_first,
            // The work that goes on may wait for one.
            Some(_) => leaves,
        };
        let (paused, held) = match self.room.state().parts.get_mut(&self.place) {
            Some(part) => (part.waiting.clone(), std::mem::take(&mut part.held_back)),
            None => return,
        };
        // What was refused has begun, and ends with its refusal.
        let paused = |post| paused.contains(&Held::Post(post));
        let unsaid = self
            .room
            .take_out(self.place, |post, told| !(told.always || answers && told.answer.is_some() || paused(post)));
        if leaves {
            held.into_iter().for_each(|answer| self.say_last(answer));
        } else {
            self.room.unsaid(&held);
        }
        self.room.unsaid(&unsaid);
        if answers && !self.room.shared {
            // The client is closed at once, or when the handle has come. One of them may not have begun by then, and until then the server can ask more.
            self.room.client.finish_replies();
        }
    }

    /// Take back a request whose caller has gone. Whether it never began.
    fn takes_back(&self, id: u64) -> bool {
        let Some(id) = i64::try_from(id).ok().map(Id::from) else { return false };
        let never = self.room.client.take_back(&Held::Call(id.clone()));
        if never {
            self.answered(&id);
        }
        never
    }

    pub(crate) fn other_origin(&self) -> Option<String> {
        self.origin.clone()
    }

    pub(crate) fn redirected(&self) -> bool {
        self.redirected
    }

    /// What the host decided for this invocation. New authorization is for the whole session, and without it only what this link waits for
    /// is given up.
    pub(crate) fn renew(&self, authorization: Option<link::Fields>) -> Result<(), NotUsed> {
        if let Some(fields) = authorization {
            return take_over(&self.room, self.sessions.as_ref(), fields);
        }
        let mut state = self.room.state();
        let waiting = state.parts.get_mut(&self.place).map(|part| std::mem::take(&mut part.waiting));
        drop(state);
        for what in waiting.iter().flatten() {
            self.room.client.give_up(what);
        }
        Ok(())
    }

    /// Also sends what waited for its turn, when that has come.
    pub(crate) async fn next(&mut self) -> Received {
        loop {
            let tickets: Vec<Ticket> = self.queue.iter().map(|queued| queued.ticket).collect();
            let next = self.until(|state, place, sorted| {
                if let Some(turn) = tickets.iter().position(|ticket| state.may_go(*ticket)) {
                    return Some(Err(turn));
                }
                // A message on its way can still be refused, and then this link waits for new authorization.
                let posting = state.sent.values().any(|told| told.place == place);
                let silent = state.ear == Ear::Deaf && !posting;
                let (lost, over, settled) = (state.lost, state.over, state.keeps.is_empty());
                let part = state.parts.get_mut(&place)?;
                part.rests = false;
                if let Some(kept) = part.take() {
                    return Some(Ok(kept));
                }
                // Without an open request of this link and without a stream for other messages, nothing can come before it sends something.
                let quiet = silent && part.asked.is_empty();
                if over || (lost && (quiet || part.cut)) {
                    return Some(Ok(Kept::of(Received::ENDED)));
                }
                // The session stands, and what this link had asked for goes on there until the kind takes it back.
                if part.cut {
                    return Some(Ok(Kept::of(Received::Behind)));
                }
                // The links that wait go on with the question about what the session itself keeps, so they must not stop before that is decided. And
                // what is there already can be a refusal, or the end of the session.
                part.rests = quiet && settled && sorted && part.waiting.is_empty();
                part.rests.then(|| Ok(Kept::of(Received::Idle)))
            });
            let kept = match next.await {
                Ok(kept) => kept,
                Err(turn) => {
                    let Queued { id, outgoing, undoes, .. } = self.queue.remove(turn);
                    let sent = if self.begins(undoes) {
                        self.request(&id, outgoing)
                    } else {
                        self.answered(&id);
                        Err(link::Failure::NotSent)
                    };
                    match sent {
                        Ok(()) => continue,
                        Err(failure) => Kept::of(Received::Failed { on: number(&id), failure }),
                    }
                }
            };
            // The kind says that a taken reply changes neither. Nobody sent `Idle`.
            if !matches!(kept.received, Received::Taken(_) | Received::Idle) {
                (self.origin, self.redirected) = (kept.origin, kept.redirected);
            }
            return kept.received;
        }
    }

    /// Hand one message over. This never waits for the server, because nobody reads meanwhile and the caller has a limit to keep.
    /// `turn`: the place that a withdrawal has already ([`Self::place`]).
    pub(crate) fn send(&mut self, outgoing: Outgoing, turn: Option<Turn>) -> Result<(), link::Failure> {
        let rested = self.room.state().parts.get(&self.place).is_some_and(|part| part.rests);
        let sent = self.hand_over(outgoing, turn, false);
        if rested && sent.is_err() {
            // Nothing has begun, so nobody will read. What came in this moment was not told to anybody, and is kept for whoever reads next.
            if let Some(part) = self.room.state().parts.get_mut(&self.place) {
                part.rests = true;
            }
        }
        sent
    }

    /// One of the last answers, when the caller has gone. It may still begin after the client was closed. If it cannot even leave, only the
    /// host can hear of it.
    pub(crate) fn say_last(&mut self, reply: Outgoing) {
        let answers = Said::of(&reply) == Said::Answer;
        if self.hand_over(reply, None, true).is_err() && answers {
            (self.room.notify)(&self.room.url, &Notice::UntakenAnswer { status: None });
        }
    }

    fn hand_over(&mut self, outgoing: Outgoing, turn: Option<Turn>, last: bool) -> Result<(), link::Failure> {
        let said = Said::of(&outgoing);
        if let Said::GivesUp(id) = &said {
            // No answer to it is to be expected any more. If it still waits, it never leaves.
            self.queue.retain(|queued| queued.id != *id);
            self.answered(id);
        }
        let Said::Request { id, address, undoes } = said else {
            self.begins(Undoes::Nothing);
            // Also for a reply: the kind has to know when nobody can have it.
            return if self.post(outgoing, last) { Ok(()) } else { Err(link::Failure::NotSent) };
        };
        if outgoing.withdraws {
            // The server's work could go on because of an answer.
            let held = self.room.take_out(self.place, |_, told| told.answer.is_some());
            if let Some(part) = self.room.state().parts.get_mut(&self.place) {
                part.held_back.extend(held);
            }
        }
        // The end of such a request could only be told as the end of everything.
        if number(&id).is_none() {
            return Err(link::Failure::NotSent);
        }
        let mut turn = turn.or_else(|| Some(self.place(address?)));
        let ticket = turn.as_ref().and_then(|turn| turn.ticket);
        // Its answer would find no room, and the work would be done for nobody. And it is noted before it is sent, because the answer may be
        // faster than the news that it was sent.
        if !self.begins(undoes) || !self.ask(&id, Asked { ticket, withdraws: outgoing.withdraws }) {
            return Err(link::Failure::NotSent);
        }
        // From here on the turn ends with the request.
        if let Some(turn) = &mut turn {
            turn.ticket = None;
        }
        match ticket.filter(|ticket| !self.room.state().may_go(*ticket)) {
            Some(ticket) => {
                self.queue.push(Queued { id, ticket, outgoing, undoes });
                Ok(())
            }
            None => self.request(&id, outgoing),
        }
    }

    /// Send a notification or an answer. If the server wants new authorization for it, it is sent again. What else becomes of it is no failure
    /// of a request. `last`: it may begin after the client was closed. Whether it was sent.
    fn post(&self, outgoing: Outgoing, last: bool) -> bool {
        let _posting = Posting::new(&self.room);
        let said = Said::of(&outgoing);
        let answers = said == Said::Answer;
        let told = Told {
            place: self.place,
            mark: outgoing.mark,
            always: matches!(said, Said::GivesUp(_) | Said::Opens),
            answer: answers.then(|| outgoing.clone()),
        };
        let (message, options) = options(outgoing);
        let sent = self.room.client.send(message, Options { parting: last || options.parting, ..options });
        if let Ok(Sent::Post(post)) = sent {
            self.claim(post, told, answers);
        }
        sent.is_ok()
    }

    /// Send a request that [`Self::ask`] has noted.
    fn request(&self, id: &Id, outgoing: Outgoing) -> Result<(), link::Failure> {
        let (message, options) = options(outgoing);
        if self.room.client.send(message, options).is_ok() {
            return Ok(());
        }
        // Every refusal of the engine comes before anything is sent.
        self.answered(id);
        Err(link::Failure::NotSent)
    }

    /// This link does something, and will read again. Whether a request may leave: a link that was cut off has no room for the answer.
    fn begins(&self, undoes: Undoes) -> bool {
        let mut state = self.room.state();
        let Some(part) = state.parts.get_mut(&self.place) else { return false };
        part.rests = false;
        !part.cut || undoes != Undoes::Nothing
    }

    /// Send a notification that a binding names, or the one that opens a session, and wait for what the server says to it. The engine's limit for
    /// a message without an outcome holds, and the kind may have a shorter one. The kind also sends it again after new authorization, and
    /// so nothing is kept. When this work is dropped, the engine is told that nobody wants the message any more. It is not told so of the one that
    /// opens a session, because others may use a shared one, and the end of any other one closes the client.
    pub(crate) async fn deliver(&mut self, outgoing: Outgoing) -> Result<(), link::Failure> {
        self.begins(Undoes::Nothing);
        (self.origin, self.redirected) = (None, false);
        let opening = Said::of(&outgoing) == Said::Opens;
        let opens = self.room.listens && opening;
        if opens {
            self.room.state().ear = Ear::Opening;
        }
        let _posting = Posting::new(&self.room);
        let (message, options) = options(outgoing);
        let outcome = match self.room.client.send(message, Options { once: true, ..options }) {
            Ok(Sent::Post(post)) => {
                let mut wanted = Wanted((!opening).then(|| (self.room.clone(), post)));
                let word = self.until(|state, _, _| state.posted.remove(&post).or(state.over.then_some(GONE)));
                let word = word.await;
                wanted.0 = None;
                match word {
                    Word::Over { outcome, redirected, .. } => {
                        self.redirected = redirected;
                        outcome
                    }
                    Word::Paused(_) => Err(link::Failure::Lost),
                }
            }
            _ => Err(link::Failure::NotSent),
        };
        let accepted = outcome.as_ref().is_ok_and(|status| is_accepted(*status));
        let begun = outcome.as_ref().is_ok_and(|status| opens_session(*status));
        if opens && !begun {
            // The engine opens no stream then.
            self.room.state().ear = Ear::Deaf;
        } else if opens {
            // A change that the next request brings about would be missed before this stream is open. Some servers send the head of the
            // response only with the first message, so the wait has a limit.
            let (reach, limit) = (self.room.reach.clone(), self.waits.ready);
            let ready = self.until(|state, _, _| (state.over || state.ear != Ear::Opening).then_some(()));
            reach.within(limit, ready).await;
            // Until there is a session again nothing can be sent. The engine has a limit for that.
            self.until(|state, _, _| (state.over || state.ear != Ear::Again).then_some(())).await;
        }
        match outcome? {
            _ if accepted => Ok(()),
            other => Err(link::Failure::Status(other)),
        }
    }

    /// Whether the id is new here.
    fn ask(&self, id: &Id, asked: Asked) -> bool {
        let mut state = self.room.state();
        let Some(part) = state.parts.get_mut(&self.place) else { return false };
        match part.asked.entry(id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(asked);
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// The server may refuse this message, or has done so already, and then it belongs to this link. `answers`: it is an answer.
    fn claim(&self, post: ExchangeId, told: Told, answers: bool) {
        let mut state = self.room.state();
        let refusal = match state.posted.remove(&post) {
            Some(Word::Over { outcome, stranger, .. }) => {
                if answers {
                    state.answer_ended(self.place, &outcome, stranger);
                }
                state.taken(told, outcome, stranger, self.room.backlog);
                return self.room.settled(state);
            }
            Some(Word::Paused(refusal)) => Some(refusal),
            None => None,
        };
        state.sent.insert(post, told);
        if answers {
            // Under the lock of the state, so its outcome was not sorted yet.
            self.room.answers.lock().unwrap_or_else(PoisonError::into_inner).insert(post, self.place);
        }
        if let Some(refusal) = refusal {
            state.wait(Some(self.place), Held::Post(post), refusal, self.room.backlog);
        }
    }

    /// A turn for this address from now on. Only the state of the room is locked, and nobody is called.
    pub(crate) fn place(&self, address: String) -> Turn {
        let ticket = self.room.state().turn(address);
        Turn { room: self.room.clone(), ticket: Some(ticket) }
    }

    /// Nothing more is awaited for this request. Its turn, if it had one.
    fn forget(&self, id: &Id) -> Option<Ticket> {
        self.room.state().parts.get_mut(&self.place)?.asked.remove(id)?.ticket
    }

    fn answered(&self, id: &Id) {
        if let Some(ticket) = self.forget(id) {
            self.room.pass(ticket);
        }
    }

    /// The engine turns the notice into the cancellation of the call's revision. What waits for the turn of the request goes on once
    /// the server took the notice. So does the last message. Each has its own connection, so they could change places.
    fn end(self, cancel: Option<u64>, last: Option<Last>) {
        let (posting, limit) = (Posting::new(&self.room), self.waits.accept);
        let mut cancelled = None;
        if let Some(id) = cancel {
            cancelled = i64::try_from(id).ok().and_then(|id| self.forget(&Id::from(id)));
            let (notice, options) = options(Outgoing::giving_up(id));
            if let Ok(Sent::Post(notice)) = self.room.client.send(notice, options) {
                if cancelled.is_some() || last.is_some() {
                    self.linger(Awaits::Accepted { notice, cancelled, last }, Some(posting), limit);
                }
                return;
            }
        }
        if let Some(ticket) = cancelled {
            self.room.pass(ticket);
        }
        let Some(last) = last else { return };
        if last.ticket.is_none_or(|ticket| self.room.state().reached(ticket)) {
            self.room.tell(last);
        } else {
            self.linger(Awaits::Turn(last), None, limit);
        }
    }

    pub(crate) fn cancel(self, id: u64) {
        self.end(Some(id), None);
    }

    /// A last request, whose answer nobody awaits.
    pub(crate) fn part(self, last: Outgoing, turn: Option<Turn>) {
        self.end(None, Some(Last::new(last, turn)));
    }

    pub(crate) fn cancel_and_part(self, id: u64, last: Outgoing, turn: Option<Turn>) {
        self.end(Some(id), Some(Last::new(last, turn)));
    }

    /// The connection ends and the session stays, because somebody was told of work in it. Only an answer to the server that is on its way is
    /// awaited, and so are the answers that the kind gave last. In a shared session this means nothing, because the connector keeps that one.
    pub(crate) fn leave(self) {
        if self.room.shared {
            return;
        }
        // `None` for a server that gave no id, and after a 404. Then there is nothing to tell.
        if let Some(session) = self.room.client.leave_session() {
            (self.room.notify)(&self.room.url, &Notice::LeftSession { session });
        }
    }

    /// The caller has gone, and the answer to its call may still bring the handle of a task. If the call has not begun, there is nothing to await.
    pub(crate) fn hear_out(self, awaited: Awaited) {
        let limit = self.waits.linger;
        self.linger(Awaits::Answer(awaited), None, limit);
    }

    /// Go on without a caller, until what is awaited has come or the time is up. No request of this link begins any more.
    fn linger(mut self, awaits: Awaits, posting: Option<Posting>, limit: Millis) {
        for queued in std::mem::take(&mut self.queue) {
            self.answered(&queued.id);
        }
        let asked: Vec<Id> = self.room.state().parts.get(&self.place).map_or_else(Vec::new, |part| {
            let begins = part.asked.iter().filter(|(_, asked)| !asked.withdraws);
            begins.map(|(id, _)| id.clone()).collect()
        });
        for id in asked {
            if self.room.client.take_back(&Held::Call(id.clone())) {
                self.answered(&id);
            }
        }
        let (room, place, own) = (self.room.clone(), self.place, self.own.take());
        let mut state = room.state();
        // Nobody is asked for it any more.
        let waiting = state.parts.get_mut(&place).map(|part| std::mem::take(&mut part.waiting));
        state.hopeless.extend(waiting.into_iter().flatten());
        state.leaving.push(Leaving { line: self, awaits, _posting: posting, _timer: None });
        // It may have come already.
        room.settled(state);
        let weak = Arc::downgrade(&room);
        let timer = room.reach.later(limit, move || {
            if let Some(room) = weak.upgrade() {
                room.let_go(place);
            }
        });
        let mut timer = Some(timer);
        for leaving in room.state().leaving.iter_mut().filter(|leaving| leaving.line.place == place) {
            leaving._timer = timer.take();
        }
        drop(timer);
        if let Some(own) = own {
            room.serve(own);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_message_is_for_a_link() {
        let said = |text: &str| Said::of(&Outgoing::new(text.to_owned(), Vec::new()));
        let request = |method: &str, params: &str| {
            said(&format!(r#"{{"jsonrpc":"2.0","id":7,"method":"{method}","params":{params}}}"#))
        };
        let notice =
            |method: &str, params: &str| said(&format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#));
        let of = |address: Option<&str>, undoes| Said::Request {
            id: Id::from(7),
            address: address.map(str::to_owned),
            undoes,
        };
        const FILE: &str = r#"{"uri":"file:///a"}"#;
        assert_eq!(request("resources/subscribe", FILE), of(Some("file:///a"), Undoes::Nothing));
        assert_eq!(request("resources/unsubscribe", FILE), of(Some("file:///a"), Undoes::Subscription));
        assert_eq!(request("resources/read", FILE), of(None, Undoes::Nothing));
        assert_eq!(request("resources/subscribe", "{}"), of(None, Undoes::Nothing));
        assert_eq!(request("tasks/cancel", r#"{"taskId":"t1"}"#), of(None, Undoes::Nothing));
        let work = Outgoing::new(r#"{"jsonrpc":"2.0","id":7,"method":"tasks/cancel"}"#.to_owned(), Vec::new());
        assert_eq!(Said::of(&Outgoing { withdraws: true, ..work }), of(None, Undoes::Work));
        assert_eq!(said(r#"{"jsonrpc":"2.0","id":"q1","result":{}}"#), Said::Answer);
        assert_eq!(said(r#"{"jsonrpc":"2.0","id":"q1","error":{"code":-1,"message":"no"}}"#), Said::Answer);
        // The member says it, and the text does not.
        assert_eq!(Said::of(&Outgoing::giving_up(7)), Said::GivesUp(Id::from(7)));
        assert_eq!(notice("notifications/cancelled", r#"{"requestId":7}"#), Said::Other);
        assert_eq!(notice("notifications/initialized", "{}"), Said::Opens);
        assert_eq!(notice("notifications/progress", r#"{"requestId":7}"#), Said::Other);
        assert_eq!(said("no message"), Said::Other);
    }
}
