//! Clients of [`mcp_streamable_http::host`] on reqwest and Tokio, for a program that uses reqwest already. It
//! decides nothing of MCP. Which way a request takes is for the program to say: with which client, through which
//! proxy, to which addresses of a name, with which certificates, and for how long.
//!
//! ```text
//! engine   Port ── Task::Open ──> Access: route, policy, way ──> a Way and Names, or nothing
//!                       │                                              │
//!                 one exchange, one connection  <──────────────────────┘
//! ```
//!
//! Every exchange has a connection of its own. So closing an exchange closes a connection, and no connection of one
//! way is ever used for another.
use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use mcp_streamable_http::{
    Millis,
    address::Address,
    client::{Head, Verb},
    driver::Event,
    fields::Fields,
    host::{self, Gate, Host, Port, Reach, Task, Unbegun},
    message::Message,
};
use reqwest::{
    Client, ClientBuilder, Method, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{HOST, HeaderMap, HeaderName, HeaderValue},
};
use same_address::is_same;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    future::{Future, pending},
    io,
    net::{Ipv4Addr, Ipv6Addr},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, Ordering::SeqCst},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    net::lookup_host,
    sync::{Notify, mpsc},
    task::{AbortHandle, JoinError, JoinHandle, JoinSet, yield_now},
    time::{Instant, sleep, sleep_until, timeout},
};

/// The library whose types [`Way::new`] takes.
pub use reqwest;

// ---- what the program decides ----

/// What the program decides, handed over once for the clients of one [`Reach`]. **Every field is needed, and none has
/// a default.**
///
/// **The host works in tasks of its own. What a program keeps beside its call, such as in a task local, is gone
/// there, and a function that looks for it finds nothing and says nothing.** So all of that is read where [`start`]
/// is called, and handed over in `known`. The functions are plain ones, which can capture nothing, and are given it.
/// A program whose decisions differ from call to call opens a host for each.
///
/// ```
/// # use mcp_streamable_http_reqwest::{Access, Policy, Way};
/// fn access(way: Way) -> Access<Way, ()> {
///     Access {
///         known: way,
///         route: |_, _| Some(()),
///         policy: Policy::EverythingIsAllowed,
///         way: |way, _, ()| Some(way.clone()),
///         sends: |_, _| {},
///     }
/// }
/// ```
///
/// Without a policy it does not compile:
///
/// ```compile_fail
/// # use mcp_streamable_http_reqwest::{Access, Policy, Way};
/// fn access(way: Way) -> Access<Way, ()> {
///     Access {
///         known: way,
///         route: |_, _| Some(()),
///         way: |way, _, ()| Some(way.clone()),
///         sends: |_, _| {},
///     }
/// }
/// ```
///
/// All of them run in the host and should return at once. If one of `route`, `policy` and `way` gives `None`, or
/// panics, nothing is sent, and the engine says so. Who wants to tell a person why keeps the reason in `known`.
pub struct Access<V, R> {
    /// All that the functions need to know, as it is where the host is opened.
    pub known: V,
    /// Directly or through which proxy, in the program's own words. `None`: there is no usable one, as when the
    /// setting for a proxy is wrong.
    pub route: fn(&V, &Towards<'_>) -> Option<R>,
    pub policy: Policy<V, R>,
    /// The client for this address and route.
    pub way: fn(&V, &Towards<'_>, R) -> Option<Way>,
    /// Told when the connection for a request stands, before any of the request goes. From here on it may have been
    /// sent. **What this was told is final once the client was closed:** a request that it did not hear of by then never
    /// goes. So a program that asks what may have left asks after it closed the client, and not before.
    ///
    /// The engine is locked meanwhile. So this only notes what it hears, waits for nothing and does not use the
    /// client.
    pub sends: fn(&V, &Going<'_>),
}

/// A request that goes now.
#[derive(Clone, Copy, Debug)]
pub struct Going<'a> {
    pub towards: Towards<'a>,
    /// GET asks for a stream, and DELETE ends a session. Every message is a POST.
    pub verb: Verb,
    /// The method of the message, such as `tools/call`. `None` if there is no message, or if it is an answer to the server.
    pub method: Option<&'a str>,
}

/// Which addresses may be asked.
pub enum Policy<V, R> {
    /// Any address, and whatever its name leads to.
    EverythingIsAllowed,
    /// Asked for each request: the first one, each redirect, and each time a stream is taken up again. `None`
    /// refuses. A rule that has nothing to judge by has to refuse as well.
    ///
    /// An address says only a name, and that can lead elsewhere the next time. So a rule that permits an address also
    /// gives the [`Names`] that this one connection finds its way with, and those hand out only what is permitted.
    /// **They are not asked for `localhost` nor for an IP address, so the rule judges those itself, by
    /// [`Towards::url`].** An IPv6 address can have an IPv4 address in it. They are asked for `localhost.` and for
    /// names under `localhost`. Through a proxy they are asked for the name of the proxy.
    Rule(fn(&V, &Towards<'_>, &R) -> Option<Names>),
}

/// Where the names of servers lead.
#[derive(Clone)]
pub struct Names(Arc<dyn Resolve>);
impl Names {
    pub fn by(resolver: Arc<dyn Resolve>) -> Self {
        Self(resolver)
    }
    /// As the system has it, with every address.
    pub fn of_the_system() -> Self {
        Self(Arc::new(System))
    }
}

/// Where a request goes. The program is asked for each one, and for each redirect that the engine follows.
#[derive(Clone, Copy, Debug)]
pub struct Towards<'a> {
    /// As the author wrote it, or the server that redirects. Its server can have capitals.
    pub address: &'a Address,
    /// The same address as it is asked: the server in lower case, and an IP address in its usual form. **Judge by
    /// this one.**
    pub url: &'a Url,
    bare: bool,
}
impl Towards<'_> {
    /// The server that this client was opened for, such as `https://a.example` or `https://a.example:8443`, always in
    /// lower case. **A certificate, a password, cookies, or roots that only one server should be judged by, are
    /// looked up with this and with nothing else.** It is `None` after a redirect to another server, also when that
    /// leads back to the first one: there only what holds for every server may be used.
    pub fn own(&self) -> Option<String> {
        (!self.bare).then(|| self.address.server())
    }
}

/// How long the parts of an exchange may take. The engine has limits of its own for whole messages, and the first one
/// that passes counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limits {
    /// For the connection: the name, TCP, the tunnel of a proxy, and TLS. When it passes, nothing was sent.
    pub connect: Duration,
    /// From the connection to the head of the answer. The time for sending is in it. `None`: as long as the server
    /// needs. A server that answers in JSON sends the head only when its work is done. When it passes, nobody knows
    /// whether the server acted.
    pub head: Option<Duration>,
    /// How long the server may send nothing of a body while somebody waits for more. `None`, the right one for a
    /// stream that is open for messages which may come at any time: for ever.
    pub idle: Option<Duration>,
}
impl Default for Limits {
    fn default() -> Self {
        Self { connect: Duration::from_secs(10), head: None, idle: None }
    }
}

/// A way to a server: a client of reqwest with everything that the program decided. Making one reads the certificates
/// of the system, so a program keeps it for as long as its decisions are the same. Clones share the client.
/// Connections are not kept.
#[derive(Clone)]
pub struct Way {
    client: Client,
    limits: Limits,
}
impl fmt::Debug for Way {
    /// Without the client, which would show its proxies and header fields.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Way").field("limits", &self.limits).finish_non_exhaustive()
    }
}
impl Way {
    /// `configure` adds what the program wants to the client that it is given, such as `proxy`, `tls_certs_only` or
    /// `identity`. It must go on from that one: **a new builder would read the proxies of the environment.** Without
    /// a proxy the way is direct.
    ///
    /// What is said here afterwards cannot be changed: reqwest follows no redirect, repeats nothing, adds no
    /// `Referer`, unpacks nothing, speaks HTTP/1.1 and keeps no connection. Names lead where the [`Policy`] says,
    /// whatever `dns_resolver` was given. The name `localhost` is this machine. The limits of [`Limits`] take the
    /// place of `timeout` and `read_timeout`, which would end a stream as well, and `tcp_user_timeout` is off.
    ///
    /// **Some settings go past the [`Policy`], and nothing here can take them back.** `resolve`, `resolve_to_addrs`,
    /// `unix_socket` and `windows_named_pipe` choose where a connection goes, and `connector_layer` can. A field of
    /// `default_headers` goes to every server that is asked with this way, also after a redirect.
    pub fn new(limits: Limits, configure: impl FnOnce(ClientBuilder) -> ClientBuilder) -> reqwest::Result<Self> {
        let here = [(Ipv4Addr::LOCALHOST, 0).into(), (Ipv6Addr::LOCALHOST, 0).into()];
        let builder = Client::builder().tls_backend_rustls().no_proxy();
        let builder = configure(builder.resolve_to_addrs("localhost", &here).http1_max_headers(256))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(limits.connect)
            .dns_resolver(Given)
            .connector_layer(Witness);
        // reqwest has 30 s, which no program would know of.
        #[cfg(any(target_os = "android", target_os = "fuchsia", target_os = "linux"))]
        let builder = builder.tcp_user_timeout(None::<Duration>);
        Ok(Self { client: builder.build()?, limits })
    }
}

/// Whether reqwest asks for this address as it is written. It changes some, and then another one would be asked than
/// the author wrote and the policy was shown. **The program says so beforehand** where the engine's user can be told
/// that an address cannot be asked. Here nothing is sent to such an address in any case.
pub fn can_ask(address: &Address) -> bool {
    target(address).is_some()
}
fn target(address: &Address) -> Option<Url> {
    let url = Url::parse(&address.url).ok()?;
    // reqwest would find the second one only after it began, and then nobody could be certain that nothing was sent.
    (is_same(&address.url, url.as_str()) && url.as_str().parse::<http::Uri>().is_ok()).then_some(url)
}

/// A host for any number of clients to which the same decisions apply, on one task of the present Tokio runtime. With
/// it comes the end of that task: it is over when every end of a caller is dropped, the last farewell is said, and no
/// message is being handed over any more. **A program that ends should wait for it, for as long as it likes to,**
/// because the runtime takes the task along and then a server is not told that a session is over. Dropping the handle
/// changes nothing. If the runtime goes first, every caller is told that nothing more comes.
pub fn start<V: Send + Sync + 'static, R: 'static>(access: Access<V, R>) -> (Reach, JoinHandle<()>) {
    let start = Instant::now();
    let bell = Arc::new(Notify::new());
    let ring = bell.clone();
    let (reach, port) = host::open(Host {
        clock: Box::new(move || Millis::try_from(start.elapsed().as_millis()).unwrap_or(Millis::MAX)),
        bell: Box::new(move || ring.notify_one()),
        secure: true,
    });
    (reach, tokio::spawn(work(port, bell, Arc::new(access))))
}

/// An [`Access`], whatever the program knows.
trait Decides: Send + Sync {
    fn choose(&self, towards: &Towards<'_>) -> Option<(Way, Names)>;
    fn sends(&self, going: &Going<'_>);
}
impl<V: Send + Sync, R> Decides for Access<V, R> {
    fn choose(&self, towards: &Towards<'_>) -> Option<(Way, Names)> {
        let route = (self.route)(&self.known, towards)?;
        let names = match &self.policy {
            Policy::EverythingIsAllowed => Names::of_the_system(),
            Policy::Rule(rule) => rule(&self.known, towards, &route)?,
        };
        Some(((self.way)(&self.known, towards, route)?, names))
    }
    fn sends(&self, going: &Going<'_>) {
        (self.sends)(&self.known, going);
    }
}

// ---- the work ----

type Report = Event<Bytes>;

/// An exchange that this host works on.
struct Open {
    /// Only to know it by. It ends itself, see [`run`].
    task: AbortHandle,
    /// One word for each piece that may be read.
    more: mpsc::Sender<()>,
    /// Nobody wants to hear more of it.
    close: Arc<Notify>,
}

async fn work(port: Port, bell: Arc<Notify>, access: Arc<dyn Decides>) {
    let (reporter, mut reports) = mpsc::channel::<(u32, Report)>(16);
    let mut running = JoinSet::new();
    let mut open: BTreeMap<u32, Open> = BTreeMap::new();
    loop {
        while let Some(task) = port.next() {
            match task {
                Task::Open { exchange, address, request, bare } => {
                    let (more, permits) = mpsc::channel(1);
                    let close = Arc::new(Notify::new());
                    let sending = Sending { access: access.clone(), address, bare, request };
                    let task = running.spawn(run(sending, exchange, permits, reporter.clone(), close.clone()));
                    open.insert(exchange, Open { task, more, close });
                }
                Task::Read { exchange } => {
                    if let Some(open) = open.get(&exchange) {
                        let _ = open.more.try_send(());
                    }
                }
                Task::Close { exchange } => {
                    if let Some(open) = open.remove(&exchange) {
                        open.close.notify_one();
                    }
                }
            }
        }
        if port.is_left() {
            for open in open.values() {
                open.close.notify_one();
            }
            // Nobody hears a report any more, and nobody may wait for that.
            drop(reports);
            while running.join_next().await.is_some() {}
            return;
        }
        let wait = port.wait();
        if wait == Some(0) {
            // Before a limit that is due goes only what is there by now. A server that never pauses would hold
            // it off for ever.
            for _ in 0..reports.len() {
                if let Ok(report) = reports.try_recv() {
                    pass_on(&port, &mut open, report);
                }
            }
            port.on_time();
            // The exchanges get their turn even if something is due again at once.
            yield_now().await;
            continue;
        }
        let time = async {
            match wait {
                Some(wait) => sleep(Duration::from_millis(wait)).await,
                None => pending().await,
            }
        };
        tokio::select! {
            // In this order, so that bytes which are there already go before a limit that becomes due.
            biased;
            Some(report) = reports.recv() => pass_on(&port, &mut open, report),
            Some(done) = running.join_next(), if !running.is_empty() => {
                // Something of the program panicked in it. Nobody else would say that this exchange is over.
                let fallen = done.err().filter(JoinError::is_panic).map(|error| error.id());
                let its = open.iter().find(|(_, open)| Some(open.task.id()) == fallen).map(|(exchange, _)| *exchange);
                if let Some(exchange) = its {
                    pass_on(&port, &mut open, (exchange, Report::Broken));
                }
            }
            () = bell.notified() => {}
            () = time => port.on_time(),
        }
    }
}

fn pass_on(port: &Port, open: &mut BTreeMap<u32, Open>, (exchange, event): (u32, Report)) {
    if event.is_end() {
        open.remove(&exchange);
    }
    port.report(exchange, event);
}

struct Sending {
    access: Arc<dyn Decides>,
    address: Arc<Address>,
    bare: bool,
    request: Unbegun,
}

/// One exchange, from the question for a way to the end of the response, or until it is closed.
async fn run(
    sending: Sending,
    exchange: u32,
    permits: mpsc::Receiver<()>,
    reports: mpsc::Sender<(u32, Report)>,
    close: Arc<Notify>,
) {
    let flow = Arc::new(Flow::default());
    let mut work = pin!(exchange_once(sending, exchange, permits, &reports, &flow));
    let end = tokio::select! {
        biased;
        () = close.notified() => None,
        end = &mut work => Some(end.unwrap_or_else(|end| end)),
    };
    flow.halt();
    if let Some(end) = end {
        let _ = reports.send((exchange, end)).await;
    }
    // `work` is dropped after this and not before. hyper would see that, and say farewell to a server that may never
    // read it.
    flow.over().await;
}

/// How it ended. `?` is used for the ends that are failures.
async fn exchange_once(
    Sending { access, address, bare, request }: Sending,
    exchange: u32,
    mut permits: mpsc::Receiver<()>,
    reports: &mpsc::Sender<(u32, Report)>,
    flow: &Arc<Flow>,
) -> Result<Report, Report> {
    let url = target(&address).ok_or(Report::NotSent)?;
    // A rule that panics has not permitted anything.
    let chosen = catch_unwind(AssertUnwindSafe(|| access.choose(&Towards { address: &address, url: &url, bare })));
    let (Way { client, limits }, names) = chosen.ok().flatten().ok_or(Report::NotSent)?;
    // reqwest wants the whole of it before it connects. It asks the gate once it has.
    let (request, gate) = request.split();
    let message = request.body.as_deref().and_then(|text| Message::parse(text).ok());
    let said = message.and_then(|message| message.method().map(str::to_owned));
    let body = Bytes::from(request.body.unwrap_or_default());
    let trace = Arc::new(Trace {
        access,
        address: address.clone(),
        url: url.clone(),
        bare,
        gate,
        verb: request.verb,
        method: said,
        names,
        empty: body.is_empty(),
        stage: AtomicU8::new(0),
        flow: flow.clone(),
    });
    let mut sent = reqwest::Request::new(method(request.verb), url);
    write_fields(sent.headers_mut(), &address.authority, &request.fields).map_err(|_| Report::NotSent)?;
    if !body.is_empty() {
        *sent.body_mut() = Some(reqwest::Body::wrap(Upload { rest: body, flow: flow.clone() }));
    }
    let mut answer = pin!(TRACE.scope(trace.clone(), async { client.execute(sent).await }));
    let (mut until, mut left) = (None, false);
    let response = loop {
        tokio::select! {
            // In this order, so that a message whose answer is there already has left before.
            biased;
            () = flow.moved.notified() => {
                if until.is_none() {
                    until = limits.head.map(|head| Instant::now() + head);
                }
                let (more, all) = flow.news();
                if all && !left {
                    left = true;
                    let _ = reports.send((exchange, Report::Uploaded)).await;
                } else if more && !left {
                    let _ = reports.send((exchange, Report::Uploading)).await;
                }
            }
            response = &mut answer => break response,
            () = passed(until) => return Err(flow.given_up().await),
        }
    };
    let mut response = response.map_err(|_| trace.end())?;
    let head = Head {
        status: response.status().as_u16(),
        fields: read_fields(response.headers()),
        partial: false,
        followed: Some(false),
    };
    let _ = reports.send((exchange, Report::Head(head))).await;
    while permits.recv().await.is_some() {
        let piece = match limits.idle {
            Some(idle) => match timeout(idle, response.chunk()).await {
                Ok(piece) => piece,
                Err(_) => return Err(flow.given_up().await),
            },
            None => response.chunk().await,
        };
        match piece.map_err(|_| Report::Broken)? {
            Some(piece) => {
                let _ = reports.send((exchange, Report::Piece(piece))).await;
            }
            None => return Ok(Report::End),
        }
    }
    // Closed by the engine, which awaits no report.
    Ok(Report::End)
}

async fn passed(until: Option<Instant>) {
    match until {
        Some(until) => sleep_until(until).await,
        None => pending().await,
    }
}

fn method(verb: Verb) -> Method {
    match verb {
        Verb::Post => Method::POST,
        Verb::Get => Method::GET,
        Verb::Delete => Method::DELETE,
    }
}

/// `Host` is as the address has it, where reqwest would write it in small letters and without the usual port.
fn write_fields(map: &mut HeaderMap, host: &str, fields: &Fields) -> Result<(), http::Error> {
    map.insert(HOST, HeaderValue::try_from(host)?);
    for (name, value) in fields {
        map.append(HeaderName::try_from(name.as_str())?, HeaderValue::try_from(value.as_str())?);
    }
    Ok(())
}

/// Names come out in lower case. Bytes outside UTF-8 become U+FFFD, which every check of the engine refuses.
fn read_fields(map: &HeaderMap) -> Fields {
    map.iter()
        .map(|(name, value)| (name.as_str().to_owned(), String::from_utf8_lossy(value.as_bytes()).into_owned()))
        .collect()
}

// ---- how far a request came ----

tokio::task_local! {
    /// That of the request which the present task sends. reqwest makes the connection in the same task, because no
    /// connection is kept that it could wait for.
    static TRACE: Arc<Trace>;
}

/// What became of the connection.
const ASKED: u8 = 1;
const MADE: u8 = 2;

/// How far one request came.
struct Trace {
    access: Arc<dyn Decides>,
    address: Arc<Address>,
    url: Url,
    bare: bool,
    gate: Gate,
    verb: Verb,
    method: Option<String>,
    /// Those of the policy, for this request alone.
    names: Names,
    stage: AtomicU8,
    /// It has no body.
    empty: bool,
    flow: Arc<Flow>,
}
impl Trace {
    /// There is a connection. `false`: the request must not go, because it was closed and that news has not come here yet.
    fn made(&self) -> bool {
        let towards = Towards { address: &self.address, url: &self.url, bare: self.bare };
        let going = Going { towards, verb: self.verb, method: self.method.as_deref() };
        let goes = self.gate.begins(|| {
            self.stage.store(MADE, SeqCst);
            self.access.sends(&going);
        });
        if goes {
            if self.empty {
                self.flow.state().all = true;
            }
            self.flow.moved.notify_one();
        }
        goes
    }

    /// What a failure before the head means. Nothing is certain once there was a connection, and neither if nobody
    /// saw one being made.
    fn end(&self) -> Report {
        if self.stage.load(SeqCst) == ASKED { Report::NotSent } else { Report::Broken }
    }
}

/// Asks the names of the present request. So a client can be kept and shared, and each connection still goes by the
/// policy of its own host.
struct Given;
impl Resolve for Given {
    fn resolve(&self, name: Name) -> Resolving {
        match TRACE.try_with(|trace| trace.names.0.clone()) {
            Ok(names) => names.resolve(name),
            Err(_) => Box::pin(async { Err("no policy was asked about this name".into()) }),
        }
    }
}

struct System;
impl Resolve for System {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<_> = lookup_host((name.as_str(), 0)).await?.collect();
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Sees whether a connection is made, and lets the request go on it or not. `reqwest::Error::is_connect` is no proof of that: it names a group of
/// errors, and nobody promises that every error before the first byte is in it. A connection that was not handed over cannot have carried a
/// request.
#[derive(Clone)]
struct Witness;
impl<S> tower_layer::Layer<S> for Witness {
    type Service = Witnessed<S>;

    fn layer(&self, inner: S) -> Witnessed<S> {
        Witnessed(inner)
    }
}

/// The error of every connector of reqwest.
type Unmade = Box<dyn Error + Send + Sync>;

#[derive(Clone)]
struct Witnessed<S>(S);
impl<S, R> tower_service::Service<R> for Witnessed<S>
where
    S: tower_service::Service<R, Error = Unmade>,
    S::Future: Send + 'static,
    S::Response: 'static,
{
    type Response = S::Response;
    type Error = Unmade;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, Unmade>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Unmade>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, to: R) -> Self::Future {
        // Nobody could ask the engine for it then, and the program would not hear of it.
        let Ok(trace) = TRACE.try_with(Arc::clone) else {
            return Box::pin(async { Err("a connection for no known request".into()) });
        };
        // Never less than there was: a second connection does not undo the first.
        trace.stage.fetch_max(ASKED, SeqCst);
        let connecting = self.0.call(to);
        Box::pin(async move {
            let made = connecting.await?;
            if trace.made() { Ok(made) } else { Err("the request was closed before it began".into()) }
        })
    }
}

/// The size of the pieces in which hyper gets a body.
const PIECE: usize = 8 << 10;
/// So many of them hyper holds at once. It must be fewer than those with which hyper 1.12 is full (16, or 408 KiB),
/// because a full one asks for nothing and cannot be told to stop.
const AHEAD: usize = 8;
/// If hyper does not let go of a body in this time, nobody waits for it any longer. Reading its source gives no case.
const PATIENCE: Duration = Duration::from_secs(5);

/// How the body of one request goes.
#[derive(Default)]
struct Flow {
    state: Mutex<State>,
    /// There is news for the exchange.
    moved: Notify,
    /// hyper has let go of the body.
    done: Notify,
}
#[derive(Default)]
struct State {
    /// hyper has begun with the body and not let go of it.
    runs: bool,
    /// No more of it may go.
    halted: bool,
    /// The pieces that hyper holds.
    held: usize,
    /// The system took more since this was last read.
    went: bool,
    /// hyper has got the last piece.
    all: bool,
    /// Of the connection, while it waits for this body.
    waker: Option<Waker>,
}
impl Flow {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether more was taken since the last time, and whether that was all.
    fn news(&self) -> (bool, bool) {
        let mut state = self.state();
        (std::mem::take(&mut state.went), state.all && state.held == 0)
    }

    /// The system, or TLS, took a piece.
    fn taken(&self) {
        let waker = {
            let mut state = self.state();
            state.held -= 1;
            state.went = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        self.moved.notify_one();
    }

    /// Nothing more goes. The connection hears of it at once, and ends.
    fn halt(&self) {
        let waker = {
            let mut state = self.state();
            state.halted = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Until hyper has let go of the body, if it ever had it.
    async fn over(&self) {
        let _ = timeout(PATIENCE, async {
            while self.state().runs {
                self.done.notified().await;
            }
        })
        .await;
    }

    /// For an exchange that ends itself while its answer is still open.
    async fn given_up(&self) -> Report {
        self.halt();
        self.over().await;
        Report::Broken
    }
}

/// The body of a request. It gives hyper no more than [`AHEAD`] pieces at once, and sees each one go. Over TLS a piece
/// goes when TLS takes it, which holds back 64 KiB.
struct Upload {
    rest: Bytes,
    flow: Arc<Flow>,
}
impl Body for Upload {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let flow = self.flow.clone();
        let mut state = flow.state();
        if state.halted {
            return Poll::Ready(Some(Err(io::ErrorKind::ConnectionAborted.into())));
        }
        if self.rest.is_empty() {
            return Poll::Ready(None);
        }
        state.runs = true;
        if state.held == AHEAD {
            state.waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let size = self.rest.len().min(PIECE);
        let bytes = self.rest.split_to(size);
        state.held += 1;
        state.all = self.rest.is_empty();
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_owner(Piece { bytes, flow: flow.clone() })))))
    }
    fn is_end_stream(&self) -> bool {
        self.rest.is_empty()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.rest.len() as u64)
    }
}
impl Drop for Upload {
    fn drop(&mut self) {
        self.flow.state().runs = false;
        self.flow.done.notify_one();
    }
}

/// hyper drops it when all of it was written.
struct Piece {
    bytes: Bytes,
    flow: Arc<Flow>,
}
impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
impl Drop for Piece {
    fn drop(&mut self) {
        self.flow.taken();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcp_streamable_http::{
        client::{Config, Limit, Options},
        driver::Settings,
    };
    use std::{
        future::{Ready, ready},
        sync::atomic::AtomicUsize,
        task::Wake,
    };
    use tower_layer::Layer;
    use tower_service::Service;

    const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;

    /// Counts how often it was woken.
    #[derive(Default)]
    struct Woken(AtomicUsize);
    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, SeqCst);
        }
    }
    impl Woken {
        fn times(&self) -> usize {
            self.0.load(SeqCst)
        }
    }

    /// The next piece, or `None` if there is none yet.
    fn take(body: &mut Upload, waker: &Waker) -> Option<Bytes> {
        match Pin::new(body).poll_frame(&mut Context::from_waker(waker)) {
            Poll::Ready(Some(Ok(frame))) => Some(frame.into_data().unwrap()),
            Poll::Pending => None,
            end => panic!("{end:?}"),
        }
    }
    /// Its last piece is one byte.
    fn message() -> (Upload, Arc<Flow>) {
        let flow = Arc::new(Flow::default());
        (Upload { rest: vec![b'a'; PIECE * AHEAD + 1].into(), flow: flow.clone() }, flow)
    }

    #[test]
    fn all_has_left_when_nothing_is_held() {
        let ((mut body, flow), woken) = (message(), Arc::new(Woken::default()));
        let waker = Waker::from(woken.clone());
        let mut held: Vec<_> = (0..AHEAD).map(|_| take(&mut body, &waker).expect("a piece")).collect();
        assert!(take(&mut body, &waker).is_none());
        assert_eq!((flow.news(), woken.times()), ((false, false), 0));
        drop(held.remove(0));
        assert_eq!((flow.news(), woken.times()), ((true, false), 1));
        let last = take(&mut body, &waker).expect("the last piece");
        assert_eq!((last.len(), body.is_end_stream()), (1, true));
        assert_eq!(flow.news(), (false, false), "it is not written yet");
        drop(held);
        assert_eq!(flow.news(), (true, false), "nor is it now");
        drop(last);
        assert_eq!(flow.news(), (true, true));
    }

    #[test]
    fn a_message_that_waits_hears_of_the_end() {
        let ((mut body, flow), woken) = (message(), Arc::new(Woken::default()));
        let waker = Waker::from(woken.clone());
        let held: Vec<_> = std::iter::from_fn(|| take(&mut body, &waker)).collect();
        assert_eq!((held.len(), woken.times()), (AHEAD, 0));
        flow.halt();
        assert_eq!(woken.times(), 1);
        let next = Pin::new(&mut body).poll_frame(&mut Context::from_waker(&waker));
        assert!(matches!(next, Poll::Ready(Some(Err(_)))), "{next:?}");
    }

    /// Makes this many connections, and then none.
    struct Makes(usize);
    impl Service<()> for Makes {
        type Response = ();
        type Error = Unmade;
        type Future = Ready<Result<(), Unmade>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Unmade>> {
            Poll::Ready(Ok(()))
        }
        fn call(&mut self, (): ()) -> Self::Future {
            let made = self.0 > 0;
            self.0 = self.0.saturating_sub(1);
            ready(made.then_some(()).ok_or("made up for this test".into()))
        }
    }

    /// CONTROL: no connection at all.
    #[tokio::test]
    async fn a_second_connection_does_not_undo_the_first() {
        for makes in [0, 1] {
            let access: Access<(), ()> = Access {
                known: (),
                route: |(), _| Some(()),
                policy: Policy::EverythingIsAllowed,
                way: |(), _, ()| None,
                sends: |(), _| {},
            };
            let address = Address::parse("http://h/").unwrap();
            let host = Host { clock: Box::new(|| 0), bell: Box::new(|| {}), secure: true };
            let (reach, port) = host::open(host);
            let (client, _deliveries) =
                reach.client("http://h/", Config::new(Limit::Unlimited), Settings::default()).unwrap();
            client.send(INITIALIZE, Options::default()).unwrap();
            let Some(Task::Open { request, .. }) = port.next() else { panic!("no request") };
            let trace = Arc::new(Trace {
                access: Arc::new(access),
                url: target(&address).unwrap(),
                address: Arc::new(address),
                bare: false,
                gate: request.split().1,
                verb: Verb::Post,
                method: None,
                names: Names::of_the_system(),
                stage: AtomicU8::new(0),
                empty: true,
                flow: Arc::default(),
            });
            let mut connector = Witness.layer(Makes(makes));
            let twice = async { (connector.call(()).await, connector.call(()).await) };
            let made = TRACE.scope(trace.clone(), twice).await;
            assert_eq!((made.0.is_ok(), made.1.is_ok()), (makes == 1, false));
            assert!(matches!((makes, trace.end()), (0, Report::NotSent) | (1, Report::Broken)), "{makes}");
        }
    }

    /// CONTROL: the test above, within an exchange.
    #[tokio::test]
    async fn no_connection_is_made_for_no_exchange() {
        let mut connector = Witness.layer(Makes(1));
        assert!(connector.call(()).await.is_err());
        assert_eq!(connector.0.0, 1, "nobody was asked for one");
    }
}
