//! What every host has to do around a [`Client`], without a runtime, a clock or a socket. The host tells what happened and
//! when ([`Driver::on_event`], [`Driver::on_time`]). It takes what to do from [`Driver::next_step`], when to come back from
//! [`Driver::deadline`], and what is for the caller from [`Driver::take`].
//!
//! It keeps four rules, none of which is a rule of MCP, but which a server and a caller can see:
//!
//! 1. Nothing more is read while more waits for the caller than the host allows. What a server does not send meanwhile is
//!    not held against it.
//! 2. What has begun, and what the caller marked as its last word, goes out before the end of the session. Nothing else begins after the caller has
//!    left.
//! 3. A client that nobody reads is closed.
//! 4. The farewell has a time limit.
use crate::{
    Millis,
    address::Address,
    client::{
        Action, Client, Config, Delivery, ExchangeId, Failure, Head, Held, HostFailure, LeftSession, Options, Refused,
        Request, Sent,
    },
    fields::Fields,
    message::{Kind, Message},
};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

/// The time for a farewell when the host names none.
pub const FAREWELL: Millis = 2000;

/// When a limit is due, the host gets one more round to find bytes that already waited.
pub const LOOK: Millis = 10;

/// The most answers to a server that it has not accepted yet.
const REPLIES: usize = 16;

/// Counted for each delivery beside its text.
const OVERHEAD: usize = 128;

/// The answer to a request of a 2025-11-25 server, with the fields that repeat it. `None` leaves the request to the caller.
pub type Reply = Arc<dyn Fn(&Message) -> Option<(String, Fields)> + Send + Sync>;

/// What a host decides beside [`Config`].
#[derive(Clone)]
pub struct Settings {
    /// The most bytes that may wait for the caller before nothing more is read. With 0 nothing is read ahead. What is read
    /// already goes on top: one piece for each open exchange, and one incomplete message for each.
    pub ahead: usize,
    /// How long notices and the end of the session may take after the caller has left.
    pub farewell: Millis,
    /// Answers what a 2025-11-25 server asks, also while the caller does not read, and the caller hears nothing of it. The
    /// revision demands a prompt answer to `ping`. A server that has not been read for a while because of `ahead` gets it late.
    pub reply: Option<Reply>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { ahead: 16 << 20, farewell: FAREWELL, reply: None }
    }
}

/// What the host shall do, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Send exactly this there, if [`Driver::begins`] still says so when the first byte could go. Follow no redirect, answer no challenge and
    /// repeat nothing. Report the head, and nothing of the body before it is asked for. `bare`: without a certificate, a trust or cookies that were
    /// given for the first server, see [`Action::Open`].
    Open { exchange: ExchangeId, address: Arc<Address>, request: Request, bare: bool },
    /// Report the next piece of the body, or its end. One piece for one permission.
    Read { exchange: ExchangeId },
    /// Give it up at once, by closing the connection or stream. Nothing has to be reported any more.
    Close { exchange: ExchangeId },
}

/// What happened to an exchange. See [`Event::is_end`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<B = Vec<u8>> {
    Head(Head),
    /// The system took more bytes of the request, and not the last ones yet. **A host that can see this says it,** often enough that a slow line
    /// does not look like one that stands still ([`Client::on_uploading`]). `fetch` does not tell it.
    Uploading,
    /// The whole request has left, with its body. **The host has to say this for every exchange,** before the head if it can:
    /// the time limit for the server begins now ([`Client::on_uploaded`]). `fetch` does not tell it, so such a host says it as soon as it has
    /// begun. Nothing has to follow from it.
    Uploaded,
    /// Any number of bytes.
    Piece(B),
    /// The body is complete.
    End,
    /// It broke, or the host cannot tell what happened.
    Broken,
    /// The host is certain that no byte of the request left. `fetch` cannot know this, so such a host says [`Event::Broken`]. So does
    /// one that followed a redirect and could not reach the other address: the request had left before.
    NotSent,
    /// There was a redirect that the host was not shown.
    HiddenRedirect,
}
impl<B> Event<B> {
    /// Whether nothing comes after it.
    pub fn is_end(&self) -> bool {
        !matches!(self, Self::Head(_) | Self::Uploading | Self::Uploaded | Self::Piece(_))
    }
}

pub struct Driver {
    client: Client,
    settings: Settings,
    open: BTreeSet<ExchangeId>,
    /// Those whose next piece can be asked for.
    ready: Vec<ExchangeId>,
    steps: VecDeque<Step>,
    /// Deliveries with their size.
    unread: VecDeque<(Delivery, usize)>,
    held: usize,
    /// Answers to the server that it has not accepted yet.
    replies: BTreeSet<ExchangeId>,
    /// Whether anybody can still read.
    heard: bool,
    /// The end of the farewell.
    until: Option<Millis>,
    /// A limit was due, and takes effect at this moment if no bytes come.
    look: Option<Millis>,
    over: bool,
}

impl Driver {
    pub fn new(endpoint: impl Into<Arc<Address>>, config: Config, settings: Settings) -> Result<Self, Refused> {
        Ok(Self::of(Client::new(endpoint, config)?, settings))
    }

    /// See [`Client::ending`]. The first call of [`Driver::leave`] begins it, and the farewell with it.
    pub fn ending(left: &LeftSession, config: Config, settings: Settings) -> Result<Self, Refused> {
        Ok(Self::of(Client::ending(left, config)?, settings))
    }

    fn of(client: Client, settings: Settings) -> Self {
        Self {
            client,
            settings,
            open: BTreeSet::new(),
            ready: Vec::new(),
            steps: VecDeque::new(),
            unread: VecDeque::new(),
            held: 0,
            replies: BTreeSet::new(),
            heard: true,
            until: None,
            look: None,
            over: false,
        }
    }

    // ---- for the caller ----

    /// Do something with the client, such as [`Client::send`]. It has already happened when this returns, so nothing said here can be
    /// overtaken by [`Driver::leave`]. The end is not for this: use `leave`.
    pub fn order<T>(&mut self, now: Millis, order: impl FnOnce(&mut Client, Millis) -> T) -> T {
        let answer = order(&mut self.client, now);
        self.settle(now);
        answer
    }

    /// The next delivery. Taking it may allow the host to read on.
    pub fn take(&mut self, now: Millis) -> Option<Delivery> {
        let (delivery, size) = self.unread.pop_front()?;
        self.held -= size;
        self.settle(now);
        Some(delivery)
    }

    pub fn has_unread(&self) -> bool {
        !self.unread.is_empty()
    }

    /// The caller has said its last word. What waits can still be taken, and ends with [`Delivery::Closed`].
    pub fn leave(&mut self, now: Millis) {
        self.client.close();
        self.until.get_or_insert(now.saturating_add(self.settings.farewell));
        self.settle(now);
    }

    /// The same, but the session stays open at the server, and only answers to it are awaited ([`Client::leave_session`]).
    pub fn leave_session(&mut self, now: Millis) -> Option<LeftSession> {
        let left = self.client.leave_session();
        self.leave(now);
        left
    }

    /// Nobody reads any more.
    pub fn unheard(&mut self, now: Millis) {
        self.heard = false;
        self.unread.clear();
        self.held = 0;
        self.leave(now);
    }

    /// Nothing will happen any more. Steps and deliveries can still wait.
    pub fn is_over(&self) -> bool {
        self.over
    }

    // ---- for the host ----

    pub fn next_step(&mut self) -> Option<Step> {
        self.steps.pop_front()
    }

    /// When to call [`Driver::on_time`]. It changes with everything else that is called here.
    pub fn deadline(&self) -> Option<Millis> {
        if self.over {
            return None;
        }
        let limit = self.client.limit().map(|limit| self.look.map_or(limit, |look| look.max(limit)));
        [self.client.wake(), limit, self.until].into_iter().flatten().min()
    }

    /// The time may have come. If it has not, nothing happens. A host that has something to report as well reports it first.
    pub fn on_time(&mut self, now: Millis) {
        if self.over {
            return;
        }
        if self.until.is_some_and(|until| until <= now) {
            return self.give_up();
        }
        let due = self.client.limit().is_some_and(|limit| limit <= now);
        if due && !self.open.is_empty() && now < *self.look.get_or_insert(now.saturating_add(LOOK)) {
            self.client.on_wake(now);
        } else {
            self.look = None;
            self.client.on_time(now);
        }
        self.settle(now);
    }

    /// Whether this request may begin. A host asks right before its first byte ([`Client::begins`]). `false`: it was closed.
    pub fn begins(&mut self, exchange: ExchangeId) -> bool {
        !self.over && self.open.contains(&exchange) && self.client.begins(exchange)
    }

    /// A report about an exchange that was closed changes nothing.
    pub fn on_event(&mut self, now: Millis, exchange: ExchangeId, event: Event<impl AsRef<[u8]>>) {
        if self.over || !self.open.contains(&exchange) {
            return;
        }
        match event {
            Event::Head(head) => {
                self.may_continue(exchange);
                self.client.on_head(now, exchange, &head);
            }
            Event::Uploading => self.client.on_uploading(now, exchange),
            Event::Uploaded => self.client.on_uploaded(now, exchange),
            Event::Piece(bytes) => {
                self.may_continue(exchange);
                self.client.on_body(now, exchange, bytes.as_ref());
            }
            Event::End => {
                self.forget(exchange);
                self.client.on_end(now, exchange);
            }
            Event::Broken => self.failed(now, exchange, HostFailure::Broken),
            Event::NotSent => self.failed(now, exchange, HostFailure::NotSent),
            Event::HiddenRedirect => self.failed(now, exchange, HostFailure::HiddenRedirect),
        }
        self.settle(now);
    }

    fn failed(&mut self, now: Millis, exchange: ExchangeId, failure: HostFailure) {
        self.forget(exchange);
        self.client.on_failure(now, exchange, failure);
    }

    fn may_continue(&mut self, exchange: ExchangeId) {
        if !self.ready.contains(&exchange) {
            self.ready.push(exchange);
        }
    }

    fn forget(&mut self, exchange: ExchangeId) -> bool {
        self.ready.retain(|ready| *ready != exchange);
        self.open.remove(&exchange)
    }

    /// Pass on what the client wants after anything has changed.
    fn settle(&mut self, now: Millis) {
        while let Some(action) = self.client.next_action() {
            match action {
                Action::Open { exchange, address, request, bare } => {
                    self.open.insert(exchange);
                    self.steps.push_back(Step::Open { exchange, address, request, bare });
                }
                Action::Close { exchange } => {
                    if self.forget(exchange) {
                        self.steps.push_back(Step::Close { exchange });
                    }
                }
                Action::Deliver(delivery) => self.deliver(now, delivery),
            }
        }
        if self.over {
            return;
        }
        let may = self.held <= self.settings.ahead;
        self.client.reading(now, may);
        // A server that does not accept answers is held up as well, but its silence is its own.
        if may && self.replies.len() < REPLIES {
            self.steps.extend(self.ready.drain(..).map(|exchange| Step::Read { exchange }));
        }
        if self.client.limit().is_none_or(|limit| now < limit) {
            self.look = None;
        }
    }

    fn deliver(&mut self, now: Millis, mut delivery: Delivery) {
        if let Delivery::Paused { what, .. } = &mut delivery {
            // The caller knows nothing of this message. It still counts as not accepted, so a server cannot have any number of them kept.
            if let Some(reply) = self.replies.iter().find(|reply| *what == Held::Post(**reply)) {
                *what = Held::Reply(*reply);
            }
        }
        match &delivery {
            Delivery::Posted { post, .. } if self.replies.remove(post) => return,
            Delivery::Message { message, .. } if self.replied(now, message) => return,
            Delivery::Closed { .. } => self.over = true,
            _ => {}
        }
        if self.heard {
            let size = OVERHEAD + text_of(&delivery);
            self.held += size;
            self.unread.push_back((delivery, size));
        }
    }

    fn replied(&mut self, now: Millis, message: &Message) -> bool {
        let Kind::Request { .. } = message.kind else { return false };
        let Some((text, fields)) = self.settings.reply.as_ref().and_then(|reply| reply(message)) else { return false };
        // What becomes of the answer concerns nobody here.
        if let Ok(Sent::Post(post)) = self.client.send(now, &text, Options { fields, ..Options::default() }) {
            self.replies.insert(post);
        }
        true
    }

    /// The farewell took too long. Somebody at the server may wait for an answer that is still on its way, so the caller hears of each.
    fn give_up(&mut self) {
        let cut = self.client.replies().filter(|(post, _)| !self.replies.contains(post));
        let lost = cut.map(|(post, redirected)| {
            let outcome = Err(Failure::Lost);
            (Delivery::Posted { post, outcome, redirected, stranger: false }, 0)
        });
        if self.heard {
            self.unread.extend(lost);
        }
        let open = std::mem::take(&mut self.open);
        self.steps.extend(open.into_iter().map(|exchange| Step::Close { exchange }));
        self.ready.clear();
        self.over = true;
        if self.heard {
            self.unread.push_back((Delivery::Closed { status: None }, 0));
        }
    }
}

fn text_of(delivery: &Delivery) -> usize {
    use crate::client::Dropped;
    let sizes = |fields: &[String]| fields.iter().map(String::len).sum::<usize>();
    match delivery {
        Delivery::Answer { message, .. } | Delivery::Message { message, .. } | Delivery::Ended { message, .. } => {
            message.text().len()
        }
        Delivery::Dropped { what: Dropped::EventName(name), text } => name.len() + text.len(),
        Delivery::Dropped { text, .. } => text.len(),
        Delivery::NotEnded { origin: Some(origin), .. } => origin.len(),
        // As sent, and once more taken apart.
        Delivery::Paused { raw, .. } => 2 * sizes(raw),
        Delivery::Failed { failure, .. } | Delivery::Posted { outcome: Err(failure), .. } => match failure {
            Failure::Status { body, .. } | Failure::Unseen { body, .. } => body.len(),
            Failure::Authorization { raw, .. } => 2 * sizes(raw),
            Failure::Redirect { location: Some(text), .. } => text.0.len(),
            Failure::ContentType(text) => text.len(),
            _ => 0,
        },
        _ => 0,
    }
}
