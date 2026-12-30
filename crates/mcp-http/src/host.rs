//! All clients of one host, with an end for the callers and an end for the host. The callers' end can be awaited in any runtime,
//! or without one. The host's end never waits: the host takes [`Port::next`] until there is nothing, sets one timer for
//! [`Port::wait`], reports what happened, and comes back when its bell rings.
//!
//! ```text
//! caller   Reach ── HttpClient, Deliveries, Sleep, Timer
//!                        │
//!                 one Driver for each client
//!                        │
//! host     Port ─── Task::{Open, Read, Close}, wait()      report(), on_time()
//! ```
//!
//! **A host asks before each request whether it may still begin** ([`Unbegun::begin`], or [`Gate::begins`] with [`Unbegun::split`]), right before
//! the first byte. Between [`Port::next`] and that byte the client can be closed or the request cancelled, and the [`Task::Close`] that says so may
//! still be on its way. With a no, nothing goes. A host that never asks has no request to send, so this cannot be forgotten by accident. Whoever
//! takes the request with [`Unbegun::split`] and does not ask the gate sends what the caller has already been told to be stopped.
//!
//! No lock is held while a waker, the bell or a function of a caller runs. The one exception is what a host notes at [`Gate::begins`].
use crate::{
    Millis,
    address::Address,
    client::{Client, Config, Delivery, ExchangeId, Held, LeftSession, Options, Refused, Request, Sent},
    driver::{Driver, Event, LOOK, Settings, Step},
    fields::Fields,
    message::Id,
};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    future::{Future, poll_fn},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

/// What a host supplies. All of it must be `Send` and `Sync`. A JavaScript object is not, so a host there keeps it in a
/// `thread_local`, as its wakers have to.
pub struct Host {
    /// Milliseconds of a clock that never goes back.
    pub clock: Box<dyn Fn() -> Millis + Send + Sync>,
    /// Says that [`Port::next`] or [`Port::wait`] has something new. It may ring in the middle of a report, so it only notes that and
    /// returns.
    pub bell: Box<dyn Fn() + Send + Sync>,
    /// Whether `https` can be reached.
    pub secure: bool,
}

/// Why there is no client. Nothing was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unopened {
    /// The address is no `http` or `https` URL, or has user information or a fragment.
    Address,
    /// `https`, and the host has no TLS.
    NoTls,
    Refused(Refused),
    /// The host is not there any more.
    Gone,
}

/// What the host shall do next, in this order. The numbers are those of all clients together and never used again. See
/// [`Step`] for what each asks.
#[derive(Debug, PartialEq, Eq)]
pub enum Task {
    /// The address is enough for the connection. **The request comes out of [`Unbegun`] only when it may go.**
    Open {
        exchange: u32,
        address: Arc<Address>,
        request: Unbegun,
        bare: bool,
    },
    Read {
        exchange: u32,
    },
    Close {
        exchange: u32,
    },
}

/// The same without the way back to this module, which would keep it alive for ever.
enum Due {
    Open { exchange: u32, address: Arc<Address>, request: Request, bare: bool },
    Read { exchange: u32 },
    Close { exchange: u32 },
}

type Listener = Box<dyn FnMut(Option<Delivery>) + Send>;
type Call = Box<dyn FnOnce() + Send>;

/// Who gets the deliveries of a client.
#[derive(Default)]
enum Reader {
    /// Nobody waits now.
    #[default]
    None,
    Waits(Waker),
    Listens(Listener),
    /// The listener is being called.
    Busy,
}

struct Seat {
    driver: Driver,
    reader: Reader,
    /// The open exchanges, by the numbers of the driver.
    numbers: BTreeMap<ExchangeId, u32>,
}
impl Seat {
    /// Whether a listener has to be called.
    fn calls(&self) -> bool {
        matches!(self.reader, Reader::Listens(_)) && (self.driver.has_unread() || self.driver.is_over())
    }
}

/// What a timer does.
enum Then {
    Nothing,
    Wake(Waker),
    Call(Call),
}

/// What waits until the lock is released. Dropping something of a caller can call in here again.
#[derive(Default)]
struct After {
    woken: Vec<Waker>,
    calls: Vec<Call>,
    dropped: Vec<Box<dyn Send>>,
}

#[derive(Default)]
struct State {
    seats: BTreeMap<u32, Seat>,
    /// The open exchanges, by the numbers that the host knows.
    exchanges: BTreeMap<u32, (u32, ExchangeId)>,
    timers: BTreeMap<u32, (Millis, Then)>,
    last: u32,
    tasks: VecDeque<Due>,
    /// The moment for which the host has set its timer.
    armed: Option<Millis>,
    after: After,
    /// The host has gone.
    gone: bool,
}

impl State {
    fn number(&mut self) -> u32 {
        self.last = self.last.checked_add(1).expect("fewer than 2^32 exchanges");
        self.last
    }

    fn deadline(&self) -> Option<Millis> {
        let clients = self.seats.values().filter_map(|seat| seat.driver.deadline());
        let timers = self.timers.values().filter(|(_, then)| !matches!(then, Then::Nothing));
        clients.chain(timers.map(|(moment, _)| *moment)).min()
    }

    fn on<T>(&mut self, id: u32, act: impl FnOnce(&mut Driver) -> T) -> Option<T> {
        let answer = act(&mut self.seats.get_mut(&id)?.driver);
        self.settle(id);
        Some(answer)
    }

    /// Pass on what one client wants.
    fn settle(&mut self, id: u32) {
        let Some(mut seat) = self.seats.remove(&id) else { return };
        while let Some(step) = seat.driver.next_step() {
            match step {
                Step::Open { exchange, address, request, bare } => {
                    let number = self.number();
                    self.exchanges.insert(number, (id, exchange));
                    seat.numbers.insert(exchange, number);
                    self.tasks.push_back(Due::Open { exchange: number, address, request, bare });
                }
                Step::Read { exchange } => {
                    let number = seat.numbers.get(&exchange);
                    self.tasks.extend(number.map(|number| Due::Read { exchange: *number }));
                }
                Step::Close { exchange } => {
                    if let Some(number) = seat.numbers.remove(&exchange) {
                        self.exchanges.remove(&number);
                        self.tasks.push_back(Due::Close { exchange: number });
                    }
                }
            }
        }
        let unread = seat.driver.has_unread();
        let ended = seat.driver.is_over() && !unread;
        match std::mem::take(&mut seat.reader) {
            Reader::Waits(waker) if ended || unread => self.after.woken.push(waker),
            reader => seat.reader = reader,
        }
        // A listener is told of the end first.
        if ended && !matches!(seat.reader, Reader::Listens(_) | Reader::Busy) {
            self.after.dropped.push(Box::new(seat));
        } else {
            self.seats.insert(id, seat);
        }
    }

    /// The next call of a listener. While it runs, its place is [`Reader::Busy`], so nobody else calls it.
    fn next_call(&mut self, now: Millis) -> Option<(u32, Listener, Option<Delivery>)> {
        let (id, seat) = self.seats.iter_mut().find(|(_, seat)| seat.calls())?;
        let id = *id;
        let Reader::Listens(listener) = std::mem::replace(&mut seat.reader, Reader::Busy) else { return None };
        let delivery = seat.driver.take(now);
        if delivery.is_some() {
            self.settle(id);
        } else {
            let seat = self.seats.remove(&id);
            self.after.dropped.push(Box::new(seat));
        }
        Some((id, listener, delivery))
    }
}

struct Inner {
    host: Host,
    state: Mutex<State>,
    /// How many of the callers' ends there are.
    callers: AtomicUsize,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut State, Millis) -> T) -> T {
        let answer = self.locked(change);
        // Whoever waits by a function is called here, one delivery at a time and in their order.
        // Looked for first, because each turn under the lock can ring the bell for tasks that it did not bring.
        while self.state().seats.values().any(Seat::calls) {
            let Some((id, mut listener, delivery)) = self.locked(State::next_call) else { break };
            let last = delivery.is_none();
            listener(delivery);
            if last {
                continue;
            }
            let kept = self.locked(|state, _| match state.seats.get_mut(&id) {
                Some(seat) => {
                    seat.reader = Reader::Listens(listener);
                    None
                }
                None => Some(listener),
            });
            // The host went away meanwhile.
            if let Some(mut listener) = kept {
                listener(None);
            }
        }
        answer
    }

    fn locked<T>(&self, change: impl FnOnce(&mut State, Millis) -> T) -> T {
        let mut state = self.state();
        let now = (self.host.clock)();
        let answer = change(&mut state, now);
        let After { woken, calls, dropped } = std::mem::take(&mut state.after);
        let news = !state.gone && (!state.tasks.is_empty() || state.deadline() != state.armed);
        drop(state);
        woken.into_iter().for_each(Waker::wake);
        calls.into_iter().for_each(|call| call());
        drop(dropped);
        if news {
            (self.host.bell)();
        }
        answer
    }
}

/// The two ends of one host.
pub fn open(host: Host) -> (Reach, Port) {
    let inner = Arc::new(Inner { host, state: Mutex::default(), callers: AtomicUsize::new(1) });
    (Reach(inner.clone()), Port(inner))
}

// ---- the host's end ----

/// Dropping it tells every caller that nothing more comes.
pub struct Port(Arc<Inner>);

impl Port {
    /// Take these until there is none, then ask [`Port::wait`].
    pub fn next(&self) -> Option<Task> {
        self.0.state().tasks.pop_front().map(|task| match task {
            Due::Open { exchange, address, request, bare } => {
                let gate = Gate { inner: self.0.clone(), exchange };
                Task::Open { exchange, address, request: Unbegun { request, gate }, bare }
            }
            Due::Read { exchange } => Task::Read { exchange },
            Due::Close { exchange } => Task::Close { exchange },
        })
    }

    /// How long to wait before [`Port::on_time`]. It replaces what an earlier answer said. `None`: no time is awaited.
    pub fn wait(&self) -> Option<Millis> {
        let mut state = self.0.state();
        state.armed = state.deadline();
        state.armed.map(|moment| moment.saturating_sub((self.0.host.clock)()))
    }

    /// The time may have come. The clock decides whether it has. Report first what there is to report.
    pub fn on_time(&self) {
        self.0.change(|state, now| {
            // The host's timer is used up.
            state.armed = None;
            let due = state.seats.iter().filter(|(_, seat)| seat.driver.deadline().is_some_and(|due| due <= now));
            let due: Vec<u32> = due.map(|(id, _)| *id).collect();
            for id in due {
                state.on(id, |driver| driver.on_time(now));
            }
            let timers = state.timers.iter().filter(|(_, (moment, _))| *moment <= now);
            let timers: Vec<u32> = timers.map(|(id, _)| *id).collect();
            for id in timers {
                let Some((moment, then)) = state.timers.remove(&id) else { continue };
                if let Then::Call(call) = then {
                    state.after.calls.push(call);
                    continue;
                }
                // It stays until the sleeper has seen it.
                state.timers.insert(id, (moment, Then::Nothing));
                if let Then::Wake(waker) = then {
                    state.after.woken.push(waker);
                }
            }
        });
    }

    /// What came of an exchange. A report about one that was closed changes nothing.
    pub fn report(&self, exchange: u32, event: Event<impl AsRef<[u8]>>) {
        self.0.change(|state, now| {
            let Some(&(id, own)) = state.exchanges.get(&exchange) else { return };
            if event.is_end() {
                state.exchanges.remove(&exchange);
                if let Some(seat) = state.seats.get_mut(&id) {
                    seat.numbers.remove(&own);
                }
            }
            state.on(id, |driver| driver.on_event(now, own, event));
        });
    }

    /// Whether nothing is kept for any caller now.
    pub fn is_idle(&self) -> bool {
        let state = self.0.state();
        state.seats.is_empty() && state.timers.is_empty() && state.tasks.is_empty()
    }

    /// Whether nobody can ever ask for anything again. The bell rings when the last caller goes.
    pub fn is_left(&self) -> bool {
        self.0.callers.load(Ordering::SeqCst) == 0 && self.is_idle()
    }
}

/// A request that has not begun. Between [`Port::next`] and its first byte its client can be closed, or the request cancelled, and then it must not
/// go any more. So this gives it only to a host that asks.
pub struct Unbegun {
    request: Request,
    gate: Gate,
}
impl Unbegun {
    /// **For a host that has a connection, or needs none, as with `fetch`: take the request right before its first byte.** `None`: send nothing. See
    /// [`Gate::begins`] for `note`.
    pub fn begin(self, note: impl FnOnce()) -> Option<Request> {
        self.gate.begins(note).then_some(self.request)
    }

    /// For a library that wants the whole request before it makes the connection. **The host has to have it stop there and ask the [`Gate`].**
    pub fn split(self) -> (Request, Gate) {
        (self.request, self.gate)
    }
}
impl PartialEq for Unbegun {
    fn eq(&self, other: &Self) -> bool {
        self.gate.exchange == other.gate.exchange && self.request == other.request
    }
}
impl Eq for Unbegun {}
impl fmt::Debug for Unbegun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.request.fmt(f)
    }
}

/// Says whether one request may begin, on any thread.
#[must_use = "without a yes from here the request must not go"]
pub struct Gate {
    inner: Arc<Inner>,
    exchange: u32,
}
impl Gate {
    /// **Ask this right before the first byte, and send nothing if it says `false`:** the exchange was closed, or its client or the host has gone.
    /// From `true` on the request counts as one that may have left, so closing the client stops it in the middle or awaits it, as [`Client::close`]
    /// has it. Asking again gives the same answer until the exchange is closed.
    ///
    /// `note` runs in the same step, and only with `true`. So whoever closes the client afterwards finds noted what may have left, and nothing is
    /// noted later. It must return at once and not call this module.
    #[must_use = "with `false` the request must not go"]
    pub fn begins(&self, note: impl FnOnce()) -> bool {
        let mut state = self.inner.state();
        let Some(&(id, own)) = state.exchanges.get(&self.exchange) else { return false };
        let may = state.seats.get_mut(&id).is_some_and(|seat| seat.driver.begins(own));
        if may {
            note();
        }
        may
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.0.change(|state, _| {
            state.gone = true;
            state.tasks.clear();
            state.exchanges.clear();
            for (_, seat) in std::mem::take(&mut state.seats) {
                state.after.dropped.push(Box::new(seat.driver));
                match seat.reader {
                    Reader::None | Reader::Busy => {}
                    Reader::Waits(waker) => state.after.woken.push(waker),
                    Reader::Listens(mut listener) => state.after.calls.push(Box::new(move || listener(None))),
                }
            }
            state.after.dropped.push(Box::new(std::mem::take(&mut state.timers)));
        });
    }
}

// ---- the callers' end ----

/// Opens clients at one host, and waits on its clock. Clones reach the same host.
pub struct Reach(Arc<Inner>);

impl Clone for Reach {
    fn clone(&self) -> Self {
        self.0.callers.fetch_add(1, Ordering::SeqCst);
        Self(self.0.clone())
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        if self.0.callers.fetch_sub(1, Ordering::SeqCst) == 1 {
            (self.0.host.bell)();
        }
    }
}

impl Reach {
    /// Nothing is sent, and the host is not asked for anything, before the first [`HttpClient::send`].
    pub fn client(&self, url: &str, config: Config, settings: Settings) -> Result<(HttpClient, Deliveries), Unopened> {
        let address = Address::parse(url).ok_or(Unopened::Address)?;
        let config = self.reaching(&address, config)?;
        let id = self.seat(Driver::new(address, config, settings).map_err(Unopened::Refused)?, |_, _| {})?;
        Ok((HttpClient { reach: self.clone(), id }, Deliveries { reach: self.clone(), id, serves: false }))
    }

    /// **End a session that a client left open** ([`HttpClient::leave_session`]), with one DELETE. The DELETE goes to the host at once, whether or
    /// not anybody waits for what is returned here. Of `config` all but the fields counts, because those of the session are in `left`. After
    /// `farewell` it is given up.
    pub fn end_session(&self, left: &LeftSession, config: Config, farewell: Millis) -> Result<Ending, Unopened> {
        let config = self.reaching(&left.address, config)?;
        let settings = Settings { farewell, ..Settings::default() };
        let driver = Driver::ending(left, config, settings).map_err(Unopened::Refused)?;
        let id = self.seat(driver, Driver::leave)?;
        Ok(Ending(Deliveries { reach: self.clone(), id, serves: false }))
    }

    fn reaching(&self, address: &Address, config: Config) -> Result<Config, Unopened> {
        let secure = self.0.host.secure;
        if address.secure && !secure {
            return Err(Unopened::NoTls);
        }
        // A redirect does not lead there either.
        Ok(Config { https: secure, ..config })
    }

    /// A place for one client, and what it does first.
    fn seat(&self, driver: Driver, first: impl FnOnce(&mut Driver, Millis)) -> Result<u32, Unopened> {
        let seat = Seat { driver, reader: Reader::None, numbers: BTreeMap::new() };
        self.0.change(|state, now| {
            if state.gone {
                return Err(Unopened::Gone);
            }
            let id = state.number();
            state.seats.insert(id, seat);
            state.on(id, |driver| first(driver, now));
            Ok(id)
        })
    }

    /// Completes after this time and never earlier.
    pub fn sleep(&self, time: Millis) -> Sleep {
        let timer = Timer { id: self.timer(time, Then::Nothing), reach: self.clone() };
        Sleep { timer, done: false }
    }

    /// Call this after a time, unless the timer is dropped before. It is not called if the host goes away.
    #[must_use = "dropping the timer stops it"]
    pub fn later(&self, time: Millis, call: impl FnOnce() + Send + 'static) -> Timer {
        Timer { id: self.timer(time, Then::Call(Box::new(call))), reach: self.clone() }
    }

    fn timer(&self, time: Millis, then: Then) -> u32 {
        self.0.change(|state, now| {
            let id = state.number();
            state.timers.insert(id, (now.saturating_add(time), then));
            id
        })
    }

    /// Await `work`, but give up after this time. Like a limit of the engine, it leaves the host one more round for what has
    /// arrived already.
    pub async fn within<T>(&self, limit: Millis, work: impl Future<Output = T>) -> Option<T> {
        let mut work = pin!(work);
        for time in [limit, LOOK] {
            let mut sleep = self.sleep(time);
            let done = poll_fn(|cx| match work.as_mut().poll(cx) {
                Poll::Ready(done) => Poll::Ready(Some(done)),
                Poll::Pending => Pin::new(&mut sleep).poll(cx).map(|()| None),
            });
            if let Some(done) = done.await {
                return Some(done);
            }
        }
        None
    }
}

/// See [`Reach::later`].
pub struct Timer {
    reach: Reach,
    id: u32,
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.reach.0.change(|state, _| {
            let timer = state.timers.remove(&self.id);
            state.after.dropped.push(Box::new(timer));
        });
    }
}

/// See [`Reach::sleep`].
pub struct Sleep {
    timer: Timer,
    done: bool,
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Timer { reach, id } = &self.timer;
        let up = self.done
            || reach.0.change(|state, now| match state.timers.get_mut(id) {
                Some((moment, _)) if *moment <= now => true,
                Some((_, then)) => {
                    let earlier = std::mem::replace(then, Then::Wake(cx.waker().clone()));
                    state.after.dropped.push(Box::new(earlier));
                    false
                }
                // The host has gone, and with it the clock.
                None => false,
            });
        self.done = up;
        if up { Poll::Ready(()) } else { Poll::Pending }
    }
}

/// The end for sending. Everything here has happened when it returns. Dropping it closes the client. **What has not begun by then never goes**
/// ([`Client::close`]): whoever needs to know that a message arrived awaits its outcome before.
pub struct HttpClient {
    reach: Reach,
    id: u32,
}

impl HttpClient {
    fn order<T>(&self, order: impl FnOnce(&mut Client, Millis) -> Result<T, Refused>) -> Result<T, Refused> {
        let done = self.reach.0.change(|state, now| state.on(self.id, |driver| driver.order(now, order)));
        done.unwrap_or(Err(Refused::Closed))
    }

    /// See [`Client::send`].
    pub fn send(&self, text: impl AsRef<str>, options: Options) -> Result<Sent, Refused> {
        self.order(|client, now| client.send(now, text.as_ref(), options))
    }

    /// See [`Client::cancel`].
    pub fn cancel(&self, id: &Id, reason: Option<&str>) -> Result<Sent, Refused> {
        self.order(|client, _| client.cancel(id, reason))
    }

    /// See [`Client::abandon`].
    pub fn abandon(&self, id: &Id) -> Result<Sent, Refused> {
        self.order(|client, _| client.abandon(id))
    }

    /// See [`Client::take_back`].
    pub fn take_back(&self, what: &Held) -> bool {
        self.order(|client, _| Ok(client.take_back(what))).unwrap_or(false)
    }

    /// See [`Client::finish_replies`].
    pub fn finish_replies(&self) {
        let _ = self.order(|client, _| {
            client.finish_replies();
            Ok(())
        });
    }

    /// See [`Client::set_fields`].
    pub fn set_fields(&self, fields: Fields) -> Result<(), Refused> {
        self.order(|client, _| client.set_fields(fields))
    }

    /// See [`Client::renew`].
    pub fn renew(&self, fields: Fields) -> Result<(), Refused> {
        self.order(|client, _| client.renew(fields))
    }

    /// See [`Client::give_up`].
    pub fn give_up(&self, what: &Held) -> bool {
        self.order(|client, _| Ok(client.give_up(what))).unwrap_or(false)
    }

    /// See [`Client::listen`].
    pub fn listen(&self) -> Result<Sent, Refused> {
        self.order(|client, _| client.listen())
    }

    /// See [`Client::session_id`].
    pub fn session_id(&self) -> Option<String> {
        self.order(|client, _| Ok(client.session_id().map(str::to_owned))).ok().flatten()
    }

    /// The deliveries then end with [`Delivery::Closed`].
    pub fn close(&self) {
        self.reach.0.change(|state, now| state.on(self.id, |driver| driver.leave(now)));
    }

    /// The same, but the session stays open at the server ([`Client::leave_session`]). [`Reach::end_session`] ends it later.
    pub fn leave_session(&self) -> Option<LeftSession> {
        self.reach.0.change(|state, now| state.on(self.id, |driver| driver.leave_session(now))).flatten()
    }
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        self.close();
    }
}

/// The end for reading. While it is not read, the host reads ahead as far as [`Settings::ahead`] allows, and then holds the servers up.
/// Dropping it closes the client.
pub struct Deliveries {
    reach: Reach,
    id: u32,
    /// A function reads instead.
    serves: bool,
}

impl Deliveries {
    /// The next one. `None` when nothing more comes. Dropping this work loses nothing.
    pub async fn recv(&mut self) -> Option<Delivery> {
        poll_fn(|cx| self.poll_recv(cx)).await
    }

    pub fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<Delivery>> {
        self.reach.0.change(|state, now| {
            let Some(seat) = state.seats.get_mut(&self.id) else { return Poll::Ready(None) };
            if let Some(delivery) = seat.driver.take(now) {
                state.settle(self.id);
                return Poll::Ready(Some(delivery));
            }
            let earlier = std::mem::replace(&mut seat.reader, Reader::Waits(cx.waker().clone()));
            state.after.dropped.push(Box::new(earlier));
            Poll::Pending
        })
    }

    /// Give every delivery to this function as soon as it comes, with no task that waits for it. `None` is the last call. It is called
    /// without a lock and may use the client, but it must not wait, and it is not called again before it has returned.
    pub fn serve(mut self, listener: impl FnMut(Option<Delivery>) + Send + 'static) {
        self.serves = true;
        let listener: Listener = Box::new(listener);
        let refused = self.reach.0.change(|state, _| match state.seats.get_mut(&self.id) {
            Some(seat) => {
                let earlier = std::mem::replace(&mut seat.reader, Reader::Listens(listener));
                state.after.dropped.push(Box::new(earlier));
                None
            }
            None => Some(listener),
        });
        // The host has gone.
        if let Some(mut listener) = refused {
            listener(None);
        }
    }
}

/// See [`Reach::end_session`]. It gives the status with which the server answered the DELETE. `None`: nobody knows whether it had the id of the
/// session. 200 and 204 say that the session is over, 404 that it was already, and 405 that this server lets no client end one. With 401 it needs
/// newer fields. **Dropping this does not stop the DELETE.**
#[must_use = "the status says whether the session is over"]
pub struct Ending(Deliveries);

impl Future for Ending {
    type Output = Option<u16>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        loop {
            match self.0.poll_recv(cx) {
                Poll::Ready(Some(Delivery::Closed { status })) => return Poll::Ready(status),
                Poll::Ready(Some(_)) => {}
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl Drop for Deliveries {
    fn drop(&mut self) {
        if !self.serves {
            self.reach.0.change(|state, now| state.on(self.id, |driver| driver.unheard(now)));
        }
    }
}
