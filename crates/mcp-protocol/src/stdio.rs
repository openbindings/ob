//! MCP over standard input and output, on the standard library, in two layers. [`PipeLink`] speaks
//! over any two pipes and starts nothing. [`StdioConnector`] starts one program for each
//! connection, and only after the host said yes, and ends it. A host that starts programs itself
//! needs the first alone.
use crate::{
    data::Server,
    link::{
        Awaited, Connector, Declined, Failure, Link, Obstacle, Outgoing, Parting, Received,
        Supplied, Work, reply_to,
    },
    wire,
};
use exact_json_value::{JsonObject, JsonValue};
use std::{
    collections::{BTreeSet, VecDeque},
    future::{Future, poll_fn},
    io::{BufRead, BufReader, Read, Write},
    pin::Pin,
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

/// The start of a program, as far as anybody may see it. **A host decides about all of it:**
/// a variable such as `NODE_OPTIONS` or `PATH` can have the same command run other code.
#[derive(Clone, Copy, Debug)]
pub struct Start<'a> {
    pub command: &'a str,
    pub args: &'a [String],
    /// Environment variables with the values that host configuration gives them.
    pub fixed: &'a [(String, String)],
    /// The names of those whose values come from the caller's context.
    pub names: &'a [&'a str],
}
/// What the host has decided already about this start. `None`: a person has to be asked first. It
/// is called any number of times, by preflight too, so **it only looks up**: it asks nobody, sends
/// nothing and changes nothing.
pub type Decided = Box<dyn Fn(&Start<'_>) -> Option<bool>>;
/// Asks a person whether this program may start so. Called once for each connection, and so once
/// for each call, and only when nothing is decided ([`Decided`]). A no ends the call. A host with
/// nobody to ask says no. Dropping the work means that the caller left.
pub type Consent = Box<dyn Fn(&Start<'_>) -> Work<'static, bool>>;
/// Brings an error that belongs to no message to somebody ([`Connector::stray_error`]).
pub type Stray = Box<dyn Fn(Option<&Server>, &JsonObject)>;

/// What becomes of the standard error of this program. Not a pipe, because nobody here would read
/// it, and a program that writes much would wait for ever.
pub type Errors = Box<dyn Fn(&Server) -> Stdio>;

/// Told of each message right before its first byte is written, on the thread that writes. **What
/// it was not told of has not left.** Once the link is dropped it is told only of what closes the
/// work, and of answers that work still waits for. What it was told of may have arrived.
///
/// It must return at once, must not panic, and must not use the link. **It must not take a lock
/// that somebody holds while using or dropping the link,** because each would wait for the other
/// for ever.
pub type Sends = Arc<dyn Fn(&str) + Send + Sync>;

/// Starts allowed programs. URLs are declined: this implementation has no HTTP client.
pub struct StdioConnector {
    decided: Decided,
    consent: Consent,
    stray: Stray,
    /// Free text for people, and no sign of an error. Without the host it is thrown away.
    pub errors: Errors,
    /// Which messages of any connection may have reached a program. `None`: nobody wants to know.
    pub sends: Option<Sends>,
    /// How long an unanswered trial is waited for. The host may change it. A program that starts
    /// more slowly than this counts as a legacy server.
    pub silence: Duration,
    /// The shortest pause between two questions about a task, also when the server names a shorter
    /// one or none.
    pub pause: Duration,
    /// The longest pause. A server may name any number, and a year is no useful answer.
    pub longest: Duration,
    /// How long a request with this method may be open. `None` sets no limit.
    pub limit: fn(&str) -> Option<Duration>,
    /// How many bytes one message may have, and how many may wait in each direction. A program that
    /// sends more than is read has to wait, and nothing is lost.
    pub largest: usize,
    /// How long a program is kept after the caller left, for the handle of a task that is then
    /// cancelled.
    pub linger: Duration,
    /// How long a program has to end by itself after its standard input was closed. That happens
    /// once everything was written, so a program that does not read is ended after this time as
    /// well.
    pub closing: Duration,
    /// How long it has after `SIGTERM`. It is killed then.
    pub stopping: Duration,
}

/// A limit for messages that no server needs long for. How long a tool or a prompt may take is for
/// the host to say, and the result of a task takes as long as the task.
fn usual_limit(method: &str) -> Option<Duration> {
    let is_quick = matches!(
        method,
        "server/discover"
            | "initialize"
            | "notifications/initialized"
            | "tools/list"
            | "tasks/get"
            | "tasks/cancel"
    );
    is_quick.then_some(Duration::from_secs(60))
}

/// How long what the server said is held back while the end of an outcome is being written. Longer
/// than a thread waits for its turn. A write that takes longer waits for a server that does not
/// read.
const SETTLES: Duration = Duration::from_secs(5);

/// A thread that panicked leaves nothing half done here.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl StdioConnector {
    pub fn new(decided: Decided, consent: Consent, stray: Stray) -> Self {
        Self {
            decided,
            consent,
            stray,
            errors: Box::new(|_| Stdio::null()),
            sends: None,
            silence: Duration::from_secs(5),
            pause: Duration::from_secs(1),
            longest: Duration::from_secs(60 * 60),
            limit: usual_limit,
            largest: 16 * 1024 * 1024,
            linger: Duration::from_secs(10),
            closing: Duration::from_secs(2),
            stopping: Duration::from_secs(2),
        }
    }
}

#[derive(Default)]
struct Alarm {
    rung: bool,
    waker: Option<Waker>,
}

/// Completes after a wait that begins when it is first polled. Its thread ends with it.
struct Timer {
    wait: Duration,
    running: Option<(Arc<Mutex<Alarm>>, mpsc::Sender<()>)>,
}
impl Timer {
    fn new(wait: Duration) -> Self {
        Self { wait, running: None }
    }
}
impl Future for Timer {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let wait = self.wait;
        let (alarm, _) = self.running.get_or_insert_with(|| {
            let (alive, gone) = mpsc::channel::<()>();
            let alarm = Arc::new(Mutex::new(Alarm::default()));
            let ringing = alarm.clone();
            std::thread::spawn(move || {
                // The other end is dropped with the timer, and then nobody is waiting.
                if gone.recv_timeout(wait) != Err(mpsc::RecvTimeoutError::Timeout) {
                    return;
                }
                let mut alarm = lock(&ringing);
                alarm.rung = true;
                if let Some(waker) = alarm.waker.take() {
                    waker.wake();
                }
            });
            (alarm, alive)
        });
        let mut alarm = lock(alarm);
        if alarm.rung {
            Poll::Ready(())
        } else {
            alarm.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// What arrived and was not taken yet.
#[derive(Default)]
struct Inbox {
    waiting: VecDeque<(usize, Received)>,
    /// The bytes of what waits.
    held: usize,
    /// Whether the last bytes of an outcome are being written. The server may have it already, and
    /// [`Received::Taken`] is still to come.
    settling: bool,
    ended: bool,
    /// Whether the link is gone, and nobody takes anything any more.
    deserted: bool,
    waker: Option<Waker>,
}
impl Inbox {
    fn put(&mut self, size: usize, received: Received) {
        self.held += size;
        self.waiting.push_back((size, received));
        self.wake();
    }
    fn take(&mut self) -> Option<Received> {
        let (size, received) = self.waiting.pop_front()?;
        self.held -= size;
        Some(received)
    }
    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// A message that has not begun to be written.
struct Line {
    message: String,
    /// Reported once it was written.
    mark: Option<u64>,
    /// Whether it closes the work. Then it goes after a stop too, and there is always room for it.
    closes: bool,
    /// Whether this link answers a `ping` with it.
    is_pong: bool,
}
impl Line {
    fn new(message: String) -> Self {
        Self { message, mark: None, closes: false, is_pong: false }
    }
    fn closing(message: String) -> Self {
        Self { closes: true, ..Self::new(message) }
    }
}

/// What is to be written and was not yet.
#[derive(Default)]
struct Outbox {
    waiting: VecDeque<Line>,
    /// The answers that waited when the client took the work back. They go only if it goes on.
    held_back: Vec<Line>,
    /// The bytes of what waits and of what is being written.
    held: usize,
    sends: Option<Sends>,
    /// Nothing follows. Standard input is closed after the last message.
    closed: bool,
    /// The program reads no more.
    broken: bool,
    /// Whether `notifications/initialized` was put here. From then on a `ping` is answered at once.
    opened: bool,
    /// Who waits until everything is written.
    waker: Option<Waker>,
}
impl Outbox {
    /// Take out what is not to stay, and return the ids of the requests among it. What has begun is
    /// not here any more.
    fn take_out(&mut self, stays: impl Fn(&Line, Option<u64>) -> bool) -> BTreeSet<u64> {
        let mut requests = BTreeSet::new();
        for line in std::mem::take(&mut self.waiting) {
            let request = request_id(&line.message);
            if stays(&line, request) {
                self.waiting.push_back(line);
            } else {
                self.held -= line.message.len();
                requests.extend(request);
            }
        }
        requests
    }

    /// What takes the work back is about to be put here, and no answer goes before it.
    fn hold_answers(&mut self) {
        for line in std::mem::take(&mut self.waiting) {
            if is_answer(&line.message) && !line.is_pong {
                self.held -= line.message.len();
                self.held_back.push(line);
            } else {
                self.waiting.push_back(line);
            }
        }
    }
}

/// What the link shares with the thread that reads and the thread that writes. Neither ever blocks
/// the other, or the link.
#[derive(Default)]
struct Pipes {
    inbox: Mutex<Inbox>,
    /// Something was taken from the inbox, or an outcome was written, or the link is gone.
    room: Condvar,
    outbox: Mutex<Outbox>,
    /// Something was put into the outbox, or it was closed.
    work: Condvar,
}

impl Pipes {
    /// One message is one line. A line that is not JSON breaks the protocol, and so does one that
    /// is too long, so reading stops there.
    fn read(&self, stdout: impl Read, largest: usize) {
        let mut stdout = BufReader::new(stdout);
        let most = u64::try_from(largest).unwrap_or(u64::MAX).saturating_add(1);
        loop {
            let mut line = Vec::new();
            if (&mut stdout).take(most).read_until(b'\n', &mut line).is_err() {
                break;
            }
            // The last line may have no end.
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            let size = line.len();
            if size > largest {
                break;
            }
            let Ok(message) = JsonValue::parse(line) else {
                break;
            };
            if self.answers_ping(&message, largest) {
                continue;
            }
            let mut inbox = self.settled();
            while !inbox.deserted && inbox.held != 0 && inbox.held.saturating_add(size) > largest {
                inbox = self.room.wait(inbox).unwrap_or_else(PoisonError::into_inner);
            }
            if !inbox.deserted {
                inbox.put(size, Received::message(message));
            }
        }
        let mut inbox = self.settled();
        inbox.ended = true;
        inbox.wake();
    }

    /// Answer a `ping` of an open 2025-11-25 session here, also while nobody takes anything from
    /// the inbox. `false` for anything else, and when there is no room for the answer. Whoever
    /// takes the message answers it then.
    fn answers_ping(&self, message: &JsonValue, largest: usize) -> bool {
        let method = message.get("method").and_then(|method| method.as_str());
        if method.as_deref() != Some("ping") || !lock(&self.outbox).opened {
            return false;
        }
        let pong = |reply: Outgoing| Line { is_pong: true, ..Line::new(reply.message) };
        reply_to(message).is_some_and(|reply| self.put(pong(reply), largest).is_ok())
    }

    /// The inbox, once nothing that the server says can overtake the word on an outcome. **It may
    /// have read the outcome although the call that writes it has not returned yet,** so what it
    /// said is held back until then. When the server does not read, that call never returns, and
    /// the wait ends.
    fn settled(&self) -> MutexGuard<'_, Inbox> {
        let is_open = |inbox: &mut Inbox| inbox.settling && !inbox.deserted;
        let waited = self.room.wait_timeout_while(lock(&self.inbox), SETTLES, is_open);
        let (mut inbox, waited) = waited.unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            inbox.settling = false;
        }
        inbox
    }

    /// Take what comes next. The inner `None` says that nothing more will come.
    fn take(&self, waker: Option<&Waker>) -> Option<Option<Received>> {
        let mut inbox = lock(&self.inbox);
        match inbox.take() {
            Some(received) => {
                self.room.notify_one();
                Some(Some(received))
            }
            None if inbox.ended => Some(None),
            None => {
                inbox.waker = waker.cloned();
                None
            }
        }
    }

    /// Nobody takes anything any more. The program is still read, so that it can end.
    fn desert(&self) {
        let mut inbox = lock(&self.inbox);
        inbox.deserted = true;
        inbox.waiting.clear();
        self.room.notify_one();
    }

    /// Queue one message. `Err` when the program reads no more or too slowly.
    fn put(&self, line: Line, largest: usize) -> Result<(), Failure> {
        let mut outbox = lock(&self.outbox);
        if outbox.broken {
            return Err(Failure::Lost);
        }
        if outbox.held > largest && !line.closes {
            // Not one byte of it was written.
            return Err(Failure::NotSent);
        }
        outbox.held += line.message.len();
        outbox.waiting.push_back(line);
        self.work.notify_one();
        Ok(())
    }

    /// Give one request up. If it still waits, neither it nor this message goes.
    fn give_up(&self, request: u64, message: String, largest: usize) -> Result<(), Failure> {
        let is_other = |_: &Line, id| id != Some(request);
        if !lock(&self.outbox).take_out(is_other).is_empty() {
            return Ok(());
        }
        self.put(Line::closing(message), largest)
    }

    /// The link is dropped. What has not begun does not go any more if it begins or continues the
    /// work. The ids of the requests that never went.
    fn stop(&self, mut parting: Option<&Parting>) -> BTreeSet<u64> {
        let mut outbox = lock(&self.outbox);
        let mut ends_a_stay = false;
        while let Some(Parting::AnswerFirst(_, rest)) = parting {
            (parting, ends_a_stay) = (rest.as_deref(), rest.is_none());
        }
        let waits =
            |call| outbox.waiting.iter().any(|line| request_id(&line.message) == Some(call));
        let is_owed = match parting {
            // The work that goes on may wait for an answer.
            Some(Parting::Leave) => true,
            // The server may hold the handle back until it has its answer.
            Some(Parting::AfterAnswer(call)) => !waits(call.call()),
            None => ends_a_stay,
            Some(_) => false,
        };
        let unsent = outbox.take_out(|line, _| line.closes || is_owed && is_answer(&line.message));
        if let Some(Parting::Leave) = parting {
            for line in std::mem::take(&mut outbox.held_back) {
                outbox.held += line.message.len();
                outbox.waiting.push_back(line);
            }
            self.work.notify_one();
        }
        unsent
    }

    /// Whether everything was written, or `Err` when it cannot be any more.
    fn written(&self, waker: &Waker) -> Poll<Result<(), Failure>> {
        let mut outbox = lock(&self.outbox);
        if outbox.broken {
            return Poll::Ready(Err(Failure::Lost));
        }
        if outbox.held == 0 {
            return Poll::Ready(Ok(()));
        }
        outbox.waker = Some(waker.clone());
        Poll::Pending
    }

    fn close(&self) {
        lock(&self.outbox).closed = true;
        self.work.notify_one();
    }

    /// Write what is put into the outbox until it is closed.
    fn write(&self, mut stdin: impl Write) {
        loop {
            // It counts as begun from here on. A pipe without any room may still keep its first
            // byte.
            let Line { message, mark, .. } = {
                let mut outbox = lock(&self.outbox);
                loop {
                    if let Some(line) = outbox.waiting.pop_front() {
                        if let Some(sends) = &outbox.sends {
                            sends(&line.message);
                        }
                        break line;
                    }
                    if outbox.closed {
                        return;
                    }
                    outbox = self.work.wait(outbox).unwrap_or_else(PoisonError::into_inner);
                }
            };
            // Some programs answer as soon as the value is complete, and not only at the end of the
            // line.
            let bytes = message.as_bytes();
            let (start, end) = bytes.split_at(bytes.len().saturating_sub(1));
            let mut written = stdin.write_all(start);
            if written.is_ok() {
                lock(&self.inbox).settling = mark.is_some();
                written = stdin.write_all(&[end, &b"\n"[..]].concat()).and_then(|()| stdin.flush());
            }
            if let Some(mark) = mark {
                let mut inbox = lock(&self.inbox);
                inbox.settling = false;
                if written.is_ok() {
                    inbox.put(0, Received::Taken(mark));
                }
                self.room.notify_one();
            }
            let mut outbox = lock(&self.outbox);
            outbox.held -= message.len();
            outbox.broken |= written.is_err();
            if let Some(waker) = outbox.waker.take() {
                waker.wake();
            }
            if written.is_err() {
                outbox.held = 0;
                let unwritten = std::mem::take(&mut outbox.waiting);
                drop(outbox);
                // Part of the first line may have been read, so nothing here is `NotSent`. What was
                // no request has no answer to wait for.
                let unwritten = unwritten.into_iter().map(|line| line.message);
                for message in std::iter::once(message).chain(unwritten) {
                    if let Some(id) = request_id(&message) {
                        let failed = Received::Failed { on: Some(id), failure: Failure::Lost };
                        lock(&self.inbox).put(0, failed);
                    }
                }
                return;
            }
        }
    }
}

/// The id of a message that waits for an answer.
fn request_id(message: &str) -> Option<u64> {
    let message = JsonValue::parse(message).ok()?;
    message.get("method")?;
    message.get("id")?.as_number()?.to_u64()
}

/// Whether this message answers a request of the server.
fn is_answer(message: &str) -> bool {
    JsonValue::parse(message).is_ok_and(|message| message.get("method").is_none())
}

/// Whether this message opens a session of 2025-11-25.
fn is_opening(message: &str) -> bool {
    let message = JsonValue::parse(message).ok();
    let method = message.as_ref().and_then(|message| message.get("method")?.as_str());
    method.as_deref() == Some("notifications/initialized")
}

/// The messages of one MCP connection over two pipes. It knows no process.
pub struct PipeLink {
    pipes: Arc<Pipes>,
    largest: usize,
    linger: Duration,
    on_drop: Option<Parting>,
    end: Option<Box<dyn FnOnce() + Send>>,
}
impl PipeLink {
    /// `stdin` is where the program reads, and `stdout` where it writes. Each has a thread of its
    /// own from now on. **Its standard error is not for this link:** whoever has a pipe there has
    /// to read it, because a program that writes much would wait for ever. `largest` and `linger`
    /// are as in [`StdioConnector`].
    ///
    /// `end` is called once, on a thread of its own, some time after the link was dropped: the last
    /// messages were handed over then, and no task is waited for any more. `stdin` is closed as
    /// soon as they are written, which never happens when the program does not read. So `end` waits
    /// for as long as the program may take to end by itself, and then ends it. The output of the
    /// program is read until it closes, and what comes is thrown away.
    pub fn new(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        largest: usize,
        linger: Duration,
        end: impl FnOnce() + Send + 'static,
    ) -> Self {
        let pipes = Arc::new(Pipes::default());
        let (writes, reads) = (pipes.clone(), pipes.clone());
        std::thread::spawn(move || writes.write(stdin));
        std::thread::spawn(move || reads.read(stdout, largest));
        Self { pipes, largest, linger, on_drop: None, end: Some(Box::new(end)) }
    }

    /// Say from now on which messages may have arrived.
    pub fn tell(&mut self, sends: Sends) {
        lock(&self.pipes.outbox).sends = Some(sends);
    }
}

impl Connector for StdioConnector {
    fn can_ask(
        &self,
        server: &Server,
        names: &[&str],
        fixed: &[(String, String)],
    ) -> Result<(), Obstacle> {
        match server {
            Server::Url(_) => Err(Obstacle::Client),
            Server::Command { command, args } => {
                match (self.decided)(&Start { command, args, fixed, names }) {
                    Some(false) => Err(Obstacle::Host),
                    Some(true) | None => Ok(()),
                }
            }
        }
    }
    fn connect<'a>(
        &'a self,
        server: &'a Server,
        supplied: Supplied,
    ) -> Work<'a, Result<Box<dyn Link>, Declined>> {
        Box::pin(async move {
            let Server::Command { command, args } = server else {
                return Err(Declined);
            };
            let Supplied { context, fixed } = supplied;
            let may_start = {
                let names: Vec<&str> = context.iter().map(|(name, _)| &**name).collect();
                let start = Start { command, args, fixed: &fixed, names: &names };
                match (self.decided)(&start) {
                    Some(decided) => decided,
                    None => (self.consent)(&start).await,
                }
            };
            if !may_start {
                return Err(Declined);
            }
            let mut child = Command::new(command)
                .args(args)
                .envs(context)
                .envs(fixed)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr((self.errors)(server))
                .spawn()
                .map_err(|_| Declined)?;
            // Both were asked for.
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                return Err(Declined);
            };
            let (closing, stopping) = (self.closing, self.stopping);
            let end = move || end(child, closing, stopping);
            let mut link = PipeLink::new(stdin, stdout, self.largest, self.linger, end);
            if let Some(sends) = &self.sends {
                link.tell(sends.clone());
            }
            Ok(Box::new(link) as Box<dyn Link>)
        })
    }
    fn silence<'a>(&'a self, server: &'a Server) -> Work<'a, ()> {
        match server {
            Server::Command { .. } => Box::pin(Timer::new(self.silence)),
            Server::Url(_) => Box::pin(std::future::pending()),
        }
    }
    fn wait<'a>(&'a self, _server: &'a Server, least_ms: Option<u64>) -> Work<'a, ()> {
        let named = Duration::from_millis(least_ms.unwrap_or(0));
        Box::pin(Timer::new(named.min(self.longest).max(self.pause)))
    }
    fn limit<'a>(&'a self, _server: &'a Server, method: &str) -> Option<Work<'a, ()>> {
        (self.limit)(method).map(|limit| Box::pin(Timer::new(limit)) as Work<'a, ()>)
    }
    fn stray_error(&self, server: Option<&Server>, message: &JsonObject) {
        (self.stray)(server, message);
    }
}

/// Wait for the answer to a cancelled call that may have become a task, and then cancel that.
fn wait_for_handle(mut awaited: Awaited, pipes: &Pipes, largest: usize, linger: Duration) {
    let begun = Instant::now();
    while begun.elapsed() < linger {
        match pipes.take(None) {
            Some(Some(Received::Message { message, .. })) => {
                let heard = awaited.hear(&message);
                let lost = heard.reply.is_some_and(|reply| {
                    let line = Line { closes: reply.withdraws, ..Line::new(reply.message) };
                    pipes.put(line, largest).is_err()
                });
                if heard.over || lost {
                    return;
                }
            }
            // Of a reply that left before the drop.
            Some(Some(Received::Taken(_))) => {}
            // The program ended, or reads no more and could not be told to cancel anything.
            Some(_) => return,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Whether the program ended within this time. One that cannot be asked counts as ended.
fn ended(child: &mut Child, within: Duration) -> bool {
    let begun = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if begun.elapsed() >= within {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Ask the program to end. The standard library has no call for `SIGTERM`, and this crate has no
/// unsafe code. The process id cannot be another program's, because the child was not waited for.
#[cfg(unix)]
fn terminate(child: &Child) {
    let mut kill = Command::new("/bin/kill");
    kill.args(["-TERM", &child.id().to_string()]);
    let _ = kill.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}
#[cfg(not(unix))]
fn terminate(_child: &Child) {}

/// The shutdown of `basic/lifecycle`: standard input is closed, wait, `SIGTERM`, wait, `SIGKILL`.
fn end(mut child: Child, closing: Duration, stopping: Duration) {
    if ended(&mut child, closing) {
        return;
    }
    terminate(&child);
    if !ended(&mut child, stopping) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Link for PipeLink {
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        let Outgoing { message, mark, gives_up, withdraws, .. } = outgoing;
        if withdraws {
            lock(&self.pipes.outbox).hold_answers();
        }
        Box::pin(std::future::ready(match gives_up {
            Some(request) => self.pipes.give_up(request, message, self.largest),
            None => {
                let line = Line { mark, closes: withdraws, ..Line::new(message) };
                self.pipes.put(line, self.largest)
            }
        }))
    }
    fn deliver(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        Box::pin(async move {
            let opens = is_opening(&outgoing.message);
            self.pipes.put(Line::new(outgoing.message), self.largest)?;
            if opens {
                // Whatever is put there from now on is written after it.
                lock(&self.pipes.outbox).opened = true;
            }
            poll_fn(|cx| self.pipes.written(cx.waker())).await
        })
    }
    fn receive(&mut self) -> Work<'_, Received> {
        Box::pin(poll_fn(|cx| match self.pipes.take(Some(cx.waker())) {
            Some(received) => Poll::Ready(received.unwrap_or(Received::ENDED)),
            None => Poll::Pending,
        }))
    }
    fn on_drop(&mut self, parting: Option<Parting>) {
        self.on_drop = parting;
    }
}

impl Drop for PipeLink {
    fn drop(&mut self) {
        let unsent = self.pipes.stop(self.on_drop.as_ref());
        // Over stdio both revisions cancel with a message.
        let (mut last, mut awaited) = (Vec::new(), None);
        let mut parting = self.on_drop.take();
        while let Some(now) = parting.take() {
            match now {
                Parting::Cancel(id) if unsent.contains(&id) => {}
                Parting::Cancel(id) => last.push(wire::cancelled(id)),
                Parting::Send(outgoing) => last.push(outgoing.message),
                // An earlier subscription may stand, although the request for this one never went.
                Parting::CancelAndSend(id, outgoing) => {
                    last.extend((!unsent.contains(&id)).then(|| wire::cancelled(id)));
                    last.push(outgoing.message);
                }
                // No answer can come for a call that never went.
                Parting::AfterAnswer(call) if unsent.contains(&call.call()) => {}
                Parting::AfterAnswer(call) => awaited = Some(call),
                Parting::AnswerFirst(replies, rest) => {
                    last.extend(replies.into_iter().map(|reply| reply.message));
                    parting = rest.map(|rest| *rest);
                }
                // The connection ends in any case.
                Parting::Leave => {}
            }
        }
        for message in last {
            let _ = self.pipes.put(Line::closing(message), self.largest);
        }
        let (pipes, largest, linger) = (self.pipes.clone(), self.largest, self.linger);
        let end = self.end.take();
        std::thread::spawn(move || {
            if let Some(awaited) = awaited {
                wait_for_handle(awaited, &pipes, largest, linger);
            }
            pipes.desert();
            pipes.close();
            if let Some(end) = end {
                end();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nobody writes here, so everything waits.
    #[test]
    fn a_ping_is_answered_also_while_the_work_is_taken_back() {
        let pipes = Pipes::default();
        lock(&pipes.outbox).opened = true;
        let answer = r#"{"jsonrpc":"2.0","id":"q1","result":{}}"#;
        pipes.put(Line::new(answer.to_owned()), 1000).unwrap();
        let ping = JsonValue::parse(r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#).unwrap();
        assert!(pipes.answers_ping(&ping, 1000));
        let mut outbox = lock(&pipes.outbox);
        outbox.hold_answers();
        let waiting: Vec<&str> = outbox.waiting.iter().map(|line| &*line.message).collect();
        assert!(matches!(waiting[..], [pong] if pong.contains("p1")), "{waiting:?}");
        assert_eq!(outbox.held, waiting[0].len());
        assert!(matches!(&outbox.held_back[..], [line] if line.message == answer));
    }

    /// The standard input of a server that answers and ends at the very moment in which it has a
    /// whole message. The call that writes this returns only much later.
    struct Quick(Option<std::io::PipeWriter>);
    impl Write for Quick {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.contains(&b'}')
                && let Some(mut stdout) = self.0.take()
            {
                stdout.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n")?;
                drop(stdout);
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Neither the answer of the server nor its end is seen before the word that it took the
    /// outcome. A reader that does not hold them back fails here each time, and not by chance.
    #[test]
    fn nothing_overtakes_the_word_on_an_outcome() {
        let (stdout, answers) = std::io::pipe().unwrap();
        let pipes = Arc::new(Pipes::default());
        let (writes, reads) = (pipes.clone(), pipes.clone());
        let writer = std::thread::spawn(move || writes.write(Quick(Some(answers))));
        let reader = std::thread::spawn(move || reads.read(stdout, 1_000));
        // Its last byte is the only brace that the server waits for.
        let outcome = Line { mark: Some(7), ..Line::new(r#"{"id":2}"#.to_owned()) };
        pipes.put(outcome, 1_000).unwrap();
        pipes.close();
        writer.join().unwrap();
        reader.join().unwrap();
        assert!(matches!(pipes.take(None), Some(Some(Received::Taken(7)))));
        assert!(matches!(pipes.take(None), Some(Some(Received::Message { .. }))));
        assert!(matches!(pipes.take(None), Some(None)));
    }
}
