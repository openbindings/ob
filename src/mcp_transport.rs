//! How ob reaches MCP servers: over HTTP, and as programs that it starts. The engine and
//! its host, or the kind's link over two pipes, carry the messages. Here is what they leave
//! to ob: which addresses may be asked and which programs may start, ob's limits and proxy,
//! and what ob knows of a call that ends early. Nothing here decides what a message means.
use crate::{
    closings,
    kinds::{
        self, Bound, CONNECT_FAILED, Carried, CredentialMask, Exchange, Hop, LeftTask,
        MaskedRequest, McpSends, McpServers, NoStart, ProgramTrouble, Programs, RefusedRedirect,
        Unanswered, credential_parts, mcp_reachable, mcp_run_of, mcp_server_name,
    },
    network::{
        self,
        address::{Barred, HandedOut, Outside},
        proxy::{self, Route},
    },
    openapi_transport::{CONNECT_LIMIT, masked_request},
    programs, service,
};
use mcp_streamable_http::{
    Millis,
    client::{Limit, Policy as Redirects, Verb, Visit},
    host::Reach,
    message::Message,
};
use mcp_streamable_http_reqwest::{Access, Limits, Names, Policy, Towards, Way, start};
use ob_tool::{
    Run,
    talk::{Messages, longest_end},
};
use openbindings::{JsonObject, JsonValue};
use openbindings_mcp::{
    data::Server,
    link::{
        Connector, Declined, Failure, Fields, Link, NotUsed, Obstacle, Outgoing, Parting, Received,
        Supplied, Work,
    },
    stdio::PipeLink,
    wire::ClientInfo,
};
use openbindings_mcp_http::{HttpConnector, Notice};
use reqwest::Url;
use std::{
    collections::HashMap,
    future::pending,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

/// Between two questions about a task, at least. The server may ask for more.
const PAUSE: Duration = Duration::from_secs(1);
/// For what a call has to close at its server. It is longer than ob waits at the end of a
/// call, so ob says when a server did not answer in time.
const FAREWELL: Millis = 10_000;
/// So many errors that name no request are told of one call, and so many tasks. The server
/// chooses how many there are.
const STRAYS: usize = 5;
/// How long a program may leave the trial unanswered before it counts as a server of an
/// older revision, which can leave out the answer. It holds the time of its start as well.
const SILENCE: Duration = Duration::from_secs(5);
/// The most that one message of a program may have.
const LARGEST: usize = 16 << 20;
/// How long ob waits for the last words of a program that ended.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// The clients are kept, since making one is slow.
#[derive(Clone, Default)]
pub(crate) struct Remote(Arc<Mutex<HashMap<(Route, Limits), Way>>>);

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Remote {
    fn way(&self, route: &Route, limits: Limits) -> Result<Way, String> {
        let mut ways = locked(&self.0);
        let key = (route.clone(), limits);
        if let Some(way) = ways.get(&key) {
            return Ok(way.clone());
        }
        let proxy = match route {
            Route::Direct => None,
            Route::Proxy(endpoint) => Some(endpoint.proxy()?),
        };
        let way = Way::new(limits, |builder| {
            let builder = builder.user_agent(network::USER_AGENT);
            match proxy {
                Some(proxy) => builder.proxy(proxy),
                None => builder,
            }
        });
        let way = way.map_err(|_| "ob could not set up its HTTP client".to_owned())?;
        ways.insert(key, way.clone());
        Ok(way)
    }
}

impl McpServers for Remote {
    type Connector = Connects;
    fn connector(&self, sends: Option<McpSends>) -> Connects {
        Connects {
            remote: self.clone(),
            sends,
            heard: Arc::default(),
        }
    }
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NoStart> {
        let placed = programs::is_there(run).and_then(|()| programs::Local.place(run));
        placed.map_err(|why| no_start(run, why))
    }
}
fn no_start(run: &Run, why: ob_tool::NotStarted) -> NoStart {
    NoStart {
        why,
        shell_script: programs::is_shell_script(run),
    }
}

/// Reaches the server of one call or one pull.
pub(crate) struct Connects {
    remote: Remote,
    /// None for a look, which sends nothing.
    sends: Option<McpSends>,
    heard: Arc<Mutex<Heard>>,
}

impl Connects {
    /// The answers of a pull have a limit as a whole. Those of a call have the caller's.
    fn is_pull(&self) -> bool {
        self.sends.as_ref().is_some_and(McpSends::is_pull)
    }

    /// What the address alone shows. A name is judged where it is resolved, and a proxy
    /// setting that ob cannot use where ob connects. A person is asked about a program
    /// where it starts.
    fn may_ask(&self, server: &Server) -> Result<(), Obstacle> {
        mcp_reachable(server)?;
        if matches!(server, Server::Command { .. }) {
            return match service::bars_programs() {
                true => Err(Obstacle::Host),
                false => Ok(()),
            };
        }
        let url = asked(server).ok_or(Obstacle::Client)?;
        let from = service::handed_out().map_err(|_| Obstacle::Host)?;
        let route = proxy::route(url.as_str());
        let barred = (from.as_ref().zip(route.as_ref().ok()))
            .and_then(|(from, route)| from.bars_on(&url, route));
        let Some(why) = barred else {
            return Ok(());
        };
        if self.sends.is_some() {
            service::bar_call(&origin(&url), why);
        }
        Err(Obstacle::Host)
    }
}

impl Connector for Connects {
    /// The variables of a program are shown to a person where it starts, and nobody is asked
    /// here.
    fn can_ask(&self, server: &Server, _: &[&str], _: &[(String, String)]) -> Result<(), Obstacle> {
        self.may_ask(server)
    }

    fn connect<'a>(
        &'a self,
        server: &'a Server,
        supplied: Supplied,
    ) -> Work<'a, Result<Box<dyn Link>, Declined>> {
        Box::pin(async move {
            // The rule is asked again here, where it counts.
            self.may_ask(server).map_err(|_| Declined)?;
            let Some(sends) = &self.sends else {
                return Err(Declined);
            };
            service::invocation_checkpoint().await;
            // Everyone who has the document can read the fixed values. Masking one would
            // only hide what a server says.
            let given = (supplied.context.iter()).flat_map(|(_, value)| credential_parts(value));
            Exchange::withhold(given.map(|part| part.into_owned()).collect::<Vec<_>>());
            if let Some(run) = mcp_run_of(server) {
                let added = ob_tool::Added {
                    withheld: &supplied.context,
                    shown: &supplied.fixed,
                };
                return talk(run, sends, added).await;
            }
            let url = asked(server).ok_or(Declined)?;
            let mut line = Line::new(&url, sends, &supplied.context);
            let answer = service::answer_limit().filter(|_| !self.is_pull());
            let limits = Limits {
                connect: CONNECT_LIMIT,
                head: answer,
                idle: None,
            };
            let known = service::handed_out()
                .map_err(|why| why.to_string())
                .and_then(|from| {
                    let route = proxy::route(url.as_str())?;
                    let way = self.remote.way(&route, limits)?;
                    Ok(Known::new(url, from, route, way))
                });
            let known = match known {
                Ok(known) => Arc::new(known),
                Err(why) => {
                    line.ended(None, false, Some(why), None);
                    return Err(Declined);
                }
            };
            line.proxy = match &known.route {
                Route::Proxy(endpoint) => Some(endpoint.authority().to_owned()),
                Route::Direct => None,
            };
            let (reach, host) = host(&known);
            let resumed = answer.map_or(Limit::Unlimited, |limit| Limit::Within(millis(limit)));
            let (home, stays) = (known.clone(), known.clone());
            let redirects = Redirects(Arc::new(move |visit| home.follows(visit)));
            let ears = Ears {
                server: mcp_server_name(server),
                mask: Exchange::credential_mask(),
                heard: self.heard.clone(),
            };
            let hears = Arc::new(move |_: &str, notice: &Notice| {
                if matches!(notice, Notice::NotEnded { .. }) {
                    stays.stays.store(true, SeqCst);
                }
                ears.hear(notice);
            });
            let mut http = HttpConnector::new(reach, resumed, redirects, hears);
            http.waits.farewell = FAREWELL;
            let Ok(link) = http.connect(server, supplied).await else {
                let why = "ob cannot send one of the source's header values";
                line.ended(None, false, Some(why.into()), None);
                return Err(Declined);
            };
            let stays = known.clone();
            closings::wait_for(&line.origin, async move {
                host.await.is_ok() && !stays.stays.load(SeqCst)
            });
            Ok(Box::new(Watched {
                link,
                known,
                line,
                heard: self.heard.clone(),
                begun: false,
                flight: None,
                answer,
            }) as Box<dyn Link>)
        })
    }

    /// An HTTP server is judged by its answers.
    fn silence<'a>(&'a self, server: &'a Server) -> Work<'a, ()> {
        match server {
            Server::Url(_) => Box::pin(pending()),
            Server::Command { .. } => Box::pin(tokio::time::sleep(SILENCE)),
        }
    }

    /// Each question of a pull has the time that a description has which ob reads from an
    /// address. It begins with the question, so it holds no time in which a person was
    /// asked, and nothing that the server says before the answer extends it.
    fn limit<'a>(&'a self, server: &'a Server, method: &str) -> Option<Work<'a, ()>> {
        let question = method.to_owned();
        self.is_pull().then(|| {
            Box::pin(async move {
                tokio::time::sleep(network::DEADLINE).await;
                Exchange::gave_up_on(Unanswered {
                    server: mcp_server_name(server),
                    question,
                    limit: network::DEADLINE,
                });
            }) as Work<'a, ()>
        })
    }

    fn wait<'a>(&'a self, _: &'a Server, least_ms: Option<u64>) -> Work<'a, ()> {
        let least = Duration::from_millis(least_ms.unwrap_or(0));
        Box::pin(tokio::time::sleep(least.max(PAUSE)))
    }

    fn client_info(&self) -> ClientInfo {
        ClientInfo::new("ob", env!("CARGO_PKG_VERSION"))
    }

    fn stray_error(&self, server: Option<&Server>, message: &JsonObject) {
        let server = server.map_or_else(|| "the server".into(), mcp_server_name);
        let message = Exchange::credential_mask().excerpt(&message.to_json());
        locked(&self.heard).stray(&server, &message);
        tell(&self.heard);
    }

    fn left_task(&self, server: &Server, task: &str, _: Option<&str>, _: Option<&str>) {
        service::leaves_task(&LeftTask {
            server: mcp_server_name(server),
            task: task.to_owned(),
        });
    }
}

/// Starts the server, which is when a person is asked about it. The end of the call or the
/// pull waits for the end of the program.
async fn talk(
    run: Run,
    sends: &McpSends,
    added: ob_tool::Added<'_>,
) -> Result<Box<dyn Link>, Declined> {
    let limits = ob_tool::Limits::default();
    let called = Arc::<AtomicBool>::default();
    // Nobody is asked about a program that is not there.
    let started = match programs::is_there(&run) {
        Ok(()) => {
            let talk = programs::Local.talk(run.clone(), added, called.clone(), &limits);
            talk.await
        }
        Err(why) => Err(why),
    };
    let talk = started.map_err(|why| {
        Exchange::program_failed(ProgramTrouble::NotStarted(no_start(&run, why)));
        Declined
    })?;
    let ending = talk.ending;
    // The handle of a task that is given up can still come. The program has most of the
    // time that ob waits at the end of a call for its own end.
    let linger = longest_end() / 4;
    let mut link = PipeLink::new(talk.input, talk.output, LARGEST, linger, move || {
        let _ = ending();
    });
    let bound = sends.name.clone();
    // What comes before the message that the binding names only opens the exchange.
    link.tell(Arc::new(move |message| {
        if !called.load(SeqCst) && names_it(read(message).as_ref(), bound.as_deref()) {
            called.store(true, SeqCst);
        }
    }));
    Ok(Box::new(Spoken {
        link,
        messages: talk.messages,
        held: None,
    }))
}

/// A message that goes out, unless ob cannot read it: an input can be so deep or so large
/// that only the message around it is over ob's limits.
fn read(message: &str) -> Option<JsonValue> {
    JsonValue::parse(message.as_bytes()).ok()
}
/// Whether this message is what the binding names. One that ob cannot read can be, and an
/// answer to the server has no method.
fn names_it(message: Option<&JsonValue>, bound: Option<&str>) -> bool {
    message.is_none_or(|message| {
        let method = message.get("method");
        method.is_some_and(|method| method.as_str().as_deref() == bound)
    })
}

/// The link to a program, which can say on its standard error why it gives no answer.
struct Spoken {
    link: PipeLink,
    messages: Messages,
    /// A failure that nobody has yet, because the work that brings it was dropped.
    held: Option<Received>,
}
impl Spoken {
    /// Keeps the last that it said. That can arrive after the end of its output.
    async fn is_silent(&self) {
        let until = Instant::now() + LAST_WORDS;
        while !self.messages.is_whole() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Exchange::program_failed(ProgramTrouble::Silent(self.messages.so_far()));
    }
}
impl Link for Spoken {
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        Box::pin(async move {
            let sent = self.link.send(outgoing).await;
            if sent.is_err() {
                self.is_silent().await;
            }
            sent
        })
    }
    fn deliver(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        Box::pin(async move {
            let taken = self.link.deliver(outgoing).await;
            if taken.is_err() {
                self.is_silent().await;
            }
            taken
        })
    }
    fn receive(&mut self) -> Work<'_, Received> {
        Box::pin(async move {
            if self.held.is_none() {
                let received = self.link.receive().await;
                if !matches!(received, Received::Failed { .. }) {
                    return received;
                }
                self.held = Some(received);
            }
            self.is_silent().await;
            self.held.take().unwrap_or(Received::ENDED)
        })
    }
    fn on_drop(&mut self, parting: Option<Parting>) {
        self.link.on_drop(parting);
    }
}

fn asked(server: &Server) -> Option<Url> {
    match server {
        Server::Url(url) => Url::parse(url).ok(),
        Server::Command { .. } => None,
    }
}
fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}
fn millis(time: Duration) -> Millis {
    Millis::try_from(time.as_millis()).unwrap_or(Millis::MAX)
}
/// The host of the engine, which works in a task of its own.
fn host(known: &Arc<Known>) -> (Reach, JoinHandle<()>) {
    start(Access {
        known: known.clone(),
        route: |known: &Arc<Known>, to| known.leads(to).then(|| known.route.clone()),
        policy: Policy::Rule(|known, to, route| known.names(to, route)),
        way: |known, _, _| Some(known.way.clone()),
        sends: |known, going| known.begins(going.verb, going.method),
    })
}

/// What is to be told of a call or a pull beside its result, each line once. A server that
/// never answers can go on saying things, so this does not grow with them.
#[derive(Default)]
struct Heard {
    lines: Vec<String>,
    strays: usize,
    tasks: Vec<LeftTask>,
    untold: Vec<Told>,
}
enum Told {
    Line(String),
    Task(LeftTask),
}
impl Heard {
    fn line(&mut self, line: String) {
        if !self.lines.contains(&line) {
            self.lines.push(line.clone());
            self.untold.push(Told::Line(line));
        }
    }
    /// An error of the server that names no request, as it is shown.
    fn stray(&mut self, server: &str, shown: &str) {
        let line = format!("{server} sent an error that names no request: {shown}");
        if self.lines.contains(&line) {
            return;
        }
        if self.strays == STRAYS {
            return self.line(format!(
                "{server} sent more errors that name no request, and ob does not show them"
            ));
        }
        self.strays += 1;
        self.line(line);
    }
    fn task(&mut self, left: LeftTask) {
        if self.tasks.contains(&left) {
            return;
        }
        if self.tasks.len() == STRAYS {
            return self.line(format!(
                "more tasks may go on at {}, and ob does not name them",
                left.server
            ));
        }
        self.tasks.push(left.clone());
        self.untold.push(Told::Task(left));
    }
}
/// Says what was heard, in the task of the call.
fn tell(heard: &Mutex<Heard>) {
    let untold = std::mem::take(&mut locked(heard).untold);
    for told in untold {
        match told {
            Told::Line(line) => service::noticed(line),
            Told::Task(left) => service::leaves_task(&left),
        }
    }
}

/// Hears what the engine notices, in a task where nobody can ask which call this is.
struct Ears {
    server: String,
    mask: CredentialMask,
    heard: Arc<Mutex<Heard>>,
}
impl Ears {
    fn hear(&self, notice: &Notice) {
        let (server, mut heard) = (&self.server, locked(&self.heard));
        let line = match notice {
            Notice::Gap => format!(
                "the connection on which {server} sends what belongs to no request broke, and what it sent until there was another did not arrive"
            ),
            Notice::NoStream => format!(
                "{server} has no connection for what belongs to no request, so nothing of that kind arrives"
            ),
            Notice::Limited { setting } => {
                let what = match *setting {
                    "max_message" => "the size of one message",
                    "resumed" => "the time without an answer after a connection broke",
                    "backlog" => "the messages that wait to be read",
                    other => other,
                };
                format!("ob's limit on {what} was reached, and ob read no further")
            }
            Notice::StrayError { message } => {
                return heard.stray(server, &self.mask.excerpt(message));
            }
            Notice::LeftTask { task, .. } => {
                let (server, task) = (server.clone(), task.clone());
                return heard.task(LeftTask { server, task });
            }
            // The others are about shared sessions, new authorization, questions of the
            // server and other origins, none of which ob has here, or about the end of a
            // session, for which ob waits.
            _ => return,
        };
        heard.line(line);
    }
}

fn system_names() -> Names {
    // A test in which a name leads nowhere for a while.
    #[cfg(all(test, unix))]
    if std::env::var_os(stops::ARGS).is_some() {
        return Names::by(Arc::new(stops::Slow));
    }
    Names::of_the_system()
}

/// What the host of the engine has to know in tasks of its own, where nobody can ask which
/// call this is.
struct Known {
    url: Url,
    /// What handed out the interface, if ob read it from an address.
    from: Option<HandedOut>,
    route: Route,
    names: Option<Outside>,
    way: Way,
    awaited: Mutex<Awaited>,
    /// The server did not end the session.
    stays: AtomicBool,
}
/// The last message whose outcome ob awaits.
#[derive(Default)]
struct Awaited {
    /// As the host reads it, for the comparison with what the host tells.
    method: Option<String>,
    /// Whether any of it may have gone out.
    sent: Arc<AtomicBool>,
}
impl Known {
    fn new(url: Url, from: Option<HandedOut>, route: Route, way: Way) -> Self {
        Self {
            names: from.as_ref().map(|from| from.resolver(&url)),
            url,
            from,
            route,
            way,
            awaited: Mutex::default(),
            stays: AtomicBool::new(false),
        }
    }
    fn is_home(&self, url: &Url) -> bool {
        url.origin() == self.url.origin()
    }
    /// The route was chosen for one origin.
    fn leads(&self, to: &Towards<'_>) -> bool {
        to.own().is_some() && self.is_home(to.url)
    }
    /// Judges the address that is asked, for every request and redirect.
    fn names(&self, to: &Towards<'_>, route: &Route) -> Option<Names> {
        let barred = (self.from.as_ref()).and_then(|from| from.bars_on(to.url, route));
        match (barred, route, &self.names) {
            (Some(_), ..) => None,
            (None, Route::Direct, Some(names)) => Some(Names::by(Arc::new(names.clone()))),
            // The name of a proxy is the person's own.
            _ => Some(system_names()),
        }
    }
    /// Nobody can be asked about another origin here.
    fn follows(&self, visit: &Visit<'_>) -> bool {
        match visit {
            Visit::First(_) => true,
            Visit::Redirect(redirect) => (redirect.to)
                .and_then(|to| Url::parse(&to.url).ok())
                .is_some_and(|to| self.is_home(&to)),
        }
    }
    fn awaits(&self, message: &str) -> Arc<AtomicBool> {
        let message = Message::parse(message).ok();
        let method = message.and_then(|message| Some(message.method()?.to_owned()));
        let sent = Arc::default();
        *locked(&self.awaited) = Awaited {
            method,
            sent: Arc::clone(&sent),
        };
        sent
    }
    /// A request has its connection and goes out, also once more after a redirect. A stream, the
    /// end of a session, a cancellation and an answer to the server are not what ob awaits. The
    /// host names no method for an answer, and none for a message that it cannot read. Where the
    /// awaited one is of that sort, both count.
    ///
    /// The engine is locked meanwhile, and lets nothing begin once it was told of a stop.
    fn begins(&self, verb: Verb, method: Option<&str>) {
        let awaited = locked(&self.awaited);
        if verb == Verb::Post && awaited.method.as_deref() == method {
            awaited.sent.store(true, SeqCst);
        }
    }
    /// What the redirect of a request led to, if that is another origin.
    fn astray(&self, location: &str) -> Option<RefusedRedirect> {
        let to = self.url.join(location).ok()?;
        if self.is_home(&to) || !to.has_host() {
            return None;
        }
        let barred = (self.from.as_ref()).and_then(|from| {
            let route = proxy::route(to.as_str()).ok()?;
            from.bars_on(&to, &route)
        });
        Some(RefusedRedirect {
            request: locked(&self.awaited).method.clone(),
            from: origin(&self.url),
            to: origin(&to),
            barred: barred.map(Barred::message),
            hint: match barred {
                Some(_) => service::saved_file_hint(),
                None => "to use that server, write its address as the url of the source, in a file of yours".into(),
            },
        })
    }
}

/// What ob writes down of the requests to one server.
struct Line {
    origin: String,
    request: MaskedRequest,
    credentials: Vec<Carried>,
    proxy: Option<String>,
    /// The method or the notification of the binding.
    name: Option<String>,
}
impl Line {
    fn new(url: &Url, sends: &McpSends, context: &[(String, String)]) -> Self {
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let carries = |field: &str| {
            let mut given = context.iter();
            given.any(|(name, _)| name.eq_ignore_ascii_case(field))
        };
        Self {
            origin: origin(url),
            request: masked_request("POST", path),
            credentials: (sends.context.iter())
                .filter(|(field, _)| carries(field))
                .map(|(field, place)| Carried {
                    scheme: field.clone(),
                    context: Some(place.clone()),
                })
                .collect(),
            proxy: None,
            name: sends.name.clone(),
        }
    }
    fn ended(
        &self,
        status: Option<u16>,
        dispatched: bool,
        failure: Option<String>,
        bound: Option<Bound>,
    ) {
        Exchange::record_change(Hop {
            origin: self.origin.clone(),
            status,
            dispatched,
            failure,
            bound,
            credentials: self.credentials.clone(),
            proxy: self.proxy.clone(),
        });
    }
}

/// A message whose outcome is awaited.
struct Flight {
    /// None for a message that ob could not read, and in it None for a notification.
    id: Option<Option<u64>>,
    began: Instant,
    settle: Box<dyn FnOnce(bool)>,
}

/// The engine's link, and what ob has to know of each message that goes through it.
struct Watched {
    link: Box<dyn Link>,
    known: Arc<Known>,
    line: Line,
    heard: Arc<Mutex<Heard>>,
    /// Whether the message that the binding names went out. What came before only opened
    /// the exchange, and has no effect.
    begun: bool,
    flight: Option<Flight>,
    answer: Option<Duration>,
}
impl Watched {
    /// Writes down that this message goes out, if its outcome will be known.
    async fn goes(&mut self, outgoing: &Outgoing) {
        service::invocation_checkpoint().await;
        let message = read(&outgoing.message);
        if (message.as_ref()).is_some_and(|message| message.get("method").is_none()) {
            return;
        }
        self.begun |= names_it(message.as_ref(), self.line.name.as_deref());
        self.settle(true);
        Exchange::refuse_redirect(None);
        let evidence = self.known.awaits(&outgoing.message);
        let sent = move || evidence.load(SeqCst);
        let settle = kinds::dispatch_started(
            &self.line.origin,
            &self.line.request,
            !self.begun,
            None,
            sent,
        );
        if !self.begun {
            kinds::dispatch_only_opens();
        }
        self.flight = Some(Flight {
            id: message.map(|message| message.get("id")?.as_number()?.to_u64()),
            began: Instant::now(),
            settle: Box::new(settle),
        });
    }
    fn settle(&mut self, sent: bool) -> Option<Duration> {
        let flight = self.flight.take()?;
        (flight.settle)(sent);
        Some(flight.began.elapsed())
    }
    fn answered(&mut self, status: u16) {
        if self.settle(true).is_some() {
            self.line.ended(Some(status), true, None, None);
        }
    }
    fn unsent(&mut self, connects: bool) {
        let Some(took) = self.settle(false) else {
            return;
        };
        let bound = (connects && took >= CONNECT_LIMIT).then_some(Bound::Connect(CONNECT_LIMIT));
        let why = connects.then(|| CONNECT_FAILED.into());
        self.line.ended(None, false, why, bound);
        let names = self.known.names.as_ref();
        if names.is_some_and(|names| names.has_refused(&self.known.url)) {
            service::bar_call(&self.line.origin, Barred::Inside);
        }
    }
    fn failed(&mut self, failure: &Failure) {
        let status = match failure {
            Failure::NotSent => return self.unsent(true),
            Failure::Lost => {
                let sent = locked(&self.known.awaited).sent.load(SeqCst);
                let Some(took) = self.settle(sent) else {
                    return;
                };
                let bound = (self.answer)
                    .filter(|limit| took >= *limit)
                    .map(Bound::Answer);
                return self.line.ended(None, sent, None, bound);
            }
            Failure::Redirected { status, location } => {
                let astray = location.as_ref().and_then(|to| self.known.astray(to));
                if let Some(astray) = astray.filter(|_| self.flight.is_some()) {
                    Exchange::refuse_redirect(Some(astray));
                }
                status
            }
            Failure::Status(status) | Failure::Unauthorized { status, .. } => status,
        };
        self.answered(*status);
    }
    fn hear(&mut self, received: &Received) {
        let open = |on: &Option<u64>| match (on, &self.flight) {
            (Some(on), Some(flight)) => flight.id.is_none_or(|id| id == Some(*on)),
            (None, flight) => flight.is_some(),
            _ => false,
        };
        match received {
            Received::Message {
                message, status, ..
            } => {
                let id = message.get("id").and_then(|id| id.as_number()?.to_u64());
                if id.is_some() && open(&id) && message.get("method").is_none() {
                    self.answered(status.unwrap_or(200));
                }
            }
            Received::Failed { on, failure } if open(on) => self.failed(failure),
            Received::Finished { on, .. } if open(&Some(*on)) => {
                self.settle(true);
            }
            _ => {}
        }
        tell(&self.heard);
    }
}
impl Drop for Watched {
    /// A message that is still open keeps what is known of it, for an end from outside. That is
    /// final once the link was dropped, and ob reads it after everything is closed.
    fn drop(&mut self) {
        tell(&self.heard);
    }
}

impl Link for Watched {
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        Box::pin(async move {
            self.goes(&outgoing).await;
            let sent = self.link.send(outgoing).await;
            if sent.is_err() {
                // It did not get as far as a connection.
                self.unsent(false);
            }
            sent
        })
    }
    fn deliver(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        Box::pin(async move {
            self.goes(&outgoing).await;
            let taken = self.link.deliver(outgoing).await;
            match &taken {
                // No other status says so.
                Ok(()) => self.answered(202),
                Err(failure) => self.failed(failure),
            }
            tell(&self.heard);
            taken
        })
    }
    fn receive(&mut self) -> Work<'_, Received> {
        Box::pin(async move {
            let received = self.link.receive().await;
            self.hear(&received);
            received
        })
    }
    fn on_drop(&mut self, parting: Option<Parting>) {
        self.link.on_drop(parting);
    }
    fn renew(&mut self, authorization: Option<Fields>) -> Result<(), NotUsed> {
        self.link.renew(authorization)
    }
    fn ends_session(&self) -> bool {
        self.link.ends_session()
    }
    fn other_origin(&self) -> Option<String> {
        self.link.other_origin()
    }
    fn redirected(&self) -> bool {
        self.link.redirected()
    }
    fn take_place(&mut self, address: &str) {
        self.link.take_place(address);
    }
}

#[cfg(all(test, unix))]
#[path = "../tests/support/mcp_stops.rs"]
mod stops;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{in_a_call, in_a_call_from};
    use tokio::net::TcpListener;

    fn by(url: &str, peer: Option<std::net::IpAddr>) -> HandedOut {
        HandedOut::by(&Url::parse(url).unwrap(), peer).unwrap()
    }
    fn far() -> HandedOut {
        by("https://api.example.com/obi.json", None)
    }
    /// What the connector knows of a call to `url`, without a proxy.
    fn known(url: &str, from: Option<HandedOut>) -> Known {
        let limits = Limits {
            connect: CONNECT_LIMIT,
            head: None,
            idle: None,
        };
        let way = Way::new(limits, |builder| builder).unwrap();
        Known::new(Url::parse(url).unwrap(), from, Route::Direct, way)
    }
    /// Asks this server once, as a call does, and gives whether ob had a link for it.
    async fn asks(url: &str) -> bool {
        let connects = Remote::default().connector(Some(McpSends::default()));
        let server = Server::Url(url.into());
        let Ok(link) = connects.connect(&server, Supplied::default()).await else {
            return false;
        };
        opens(link).await;
        true
    }
    async fn opens(mut link: Box<dyn Link>) {
        let message = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let _ = link.send(Outgoing::new(message.into(), vec![])).await;
        // Whatever comes of it, for as long as a connection takes.
        let _ = tokio::time::timeout(Duration::from_millis(500), link.receive()).await;
    }
    async fn came(listener: &TcpListener) -> bool {
        let wait = Duration::from_millis(50);
        tokio::time::timeout(wait, listener.accept()).await.is_ok()
    }

    /// The document told nothing of where the call goes. The connector still judges the
    /// address, and it asks nobody where it does not know which call this is.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn the_connector_judges_the_address_itself() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        assert!(!in_a_call_from(far(), asks(&url)).await);
        assert!(!came(&listener).await, "from an address");

        let its = url.clone();
        let apart = async {
            let apart = tokio::task::spawn_local(async move { asks(&its).await });
            assert!(!apart.await.unwrap());
        };
        tokio::task::LocalSet::new()
            .run_until(in_a_call(apart))
            .await;
        assert!(!came(&listener).await, "in a task of its own");

        assert!(in_a_call(asks(&url)).await);
        assert!(came(&listener).await, "from a file");
        let own = by(&url, Some([127, 0, 0, 1].into()));
        assert!(in_a_call_from(own, asks(&url)).await);
        assert!(came(&listener).await, "from where the interface came from");
    }

    /// The engine also asks for what nobody sent through the connector, such as a redirect. So
    /// each address is judged once more where a request to it goes out.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn every_request_is_judged_where_it_goes_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let own = by(&url, Some([127, 0, 0, 1].into()));
        for (from, goes_out) in [(None, true), (Some(far()), false), (Some(own), true)] {
            let known = Arc::new(known(&url, from));
            let (reach, _) = host(&known);
            let everywhere = Redirects(Arc::new(|_: &Visit<'_>| true));
            let hears = Arc::new(|_: &str, _: &Notice| ());
            let http = HttpConnector::new(reach, Limit::Unlimited, everywhere, hears);
            let server = Server::Url(url.clone());
            let link = http.connect(&server, Supplied::default()).await;
            opens(link.unwrap_or_else(|_| panic!("no link"))).await;
            assert_eq!(came(&listener).await, goes_out);
        }
    }

    /// Only the connection shows where a name leads.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn a_name_that_leads_here_gets_no_connection_from_an_address() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://leads-here.test:{port}/mcp");
        assert!(in_a_call_from(far(), asks(&url)).await);
        assert!(!came(&listener).await, "from an address");
        let own = by(&url, Some([127, 0, 0, 1].into()));
        assert!(in_a_call_from(own, asks(&url)).await);
        assert!(came(&listener).await, "from where the interface came from");
    }

    /// A look says no as well, and leaves no reason behind for the call.
    #[tokio::test]
    async fn a_look_asks_nobody_and_says_what_the_address_shows() {
        let server = Server::Url("http://127.0.0.1:9/mcp".into());
        let look = || Remote::default().connector(None).may_ask(&server);
        in_a_call_from(far(), async {
            assert_eq!(look(), Err(Obstacle::Host));
        })
        .await;
        in_a_call(async { assert_eq!(look(), Ok(())) }).await;
        assert_eq!(look(), Err(Obstacle::Host));
        let program = Server::Command {
            command: "notes-mcp".into(),
            args: vec![],
        };
        let look = || Remote::default().connector(None).may_ask(&program);
        in_a_call_from(far(), async {
            assert_eq!(look(), Err(Obstacle::Host));
        })
        .await;
        // A person is asked where it starts.
        in_a_call(async { assert_eq!(look(), Ok(())) }).await;
        assert_eq!(look(), Err(Obstacle::Host));
    }

    /// The server's address can hold a secret, and so can the one that it leads on to.
    #[test]
    fn a_refused_redirect_names_origins_alone() {
        let known = known("https://mcp.example.com/mcp?key=made-up", None);
        let led = |to: &str| known.astray(to).map(|it| (it.from, it.to, it.barred));
        let from = "https://mcp.example.com".to_owned();
        assert_eq!(
            led("https://eu.example.net:8443/secret?token=made-up"),
            Some((from.clone(), "https://eu.example.net:8443".into(), None))
        );
        // Another scheme or port is another origin.
        assert_eq!(
            led("http://mcp.example.com/mcp"),
            Some((from, "http://mcp.example.com".into(), None))
        );
        for within in ["/elsewhere", "https://mcp.example.com:443/", "not a: place"] {
            assert_eq!(led(within), None, "{within}");
        }
    }

    /// Leads the first message to another origin, and loses the others.
    struct Leads(bool);
    impl Link for Leads {
        fn send(&mut self, _: Outgoing) -> Work<'_, Result<(), Failure>> {
            Box::pin(async { Err(Failure::NotSent) })
        }
        fn deliver(&mut self, _: Outgoing) -> Work<'_, Result<(), Failure>> {
            let location = Some("https://eu.example.net/".to_owned());
            let failure = match std::mem::take(&mut self.0) {
                true => Failure::Redirected {
                    status: 307,
                    location,
                },
                false => Failure::Lost,
            };
            Box::pin(async { Err(failure) })
        }
        fn receive(&mut self) -> Work<'_, Received> {
            Box::pin(pending())
        }
        fn on_drop(&mut self, _: Option<Parting>) {}
    }
    /// A person can think for as long as they like about a program, so the time of a question
    /// begins with it. A call has the time that its caller gives it.
    #[tokio::test(start_paused = true)]
    async fn the_time_of_a_question_of_a_pull_begins_with_it() {
        let server = Server::Command {
            command: "notes-mcp".into(),
            args: vec![],
        };
        let of = |name: Option<&str>| {
            Remote::default().connector(Some(McpSends {
                name: name.map(Into::into),
                ..Default::default()
            }))
        };
        let (pull, call) = (of(None), of(Some("tools/call")));
        assert!(call.limit(&server, "tools/list").is_none());
        let limit = pull.limit(&server, "tools/list").unwrap();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let asked = tokio::time::Instant::now();
        let given_up = Exchange::observe(false, async {
            limit.await;
            Exchange::current().unwrap().unanswered.unwrap()
        });
        let given_up = given_up.await;
        assert!((network::DEADLINE..Duration::from_secs(31)).contains(&asked.elapsed()));
        assert_eq!(
            (&*given_up.server, &*given_up.question),
            ("notes-mcp", "tools/list")
        );
    }

    /// A call can go on after a question that was led elsewhere, and end for another reason.
    #[tokio::test]
    async fn a_refused_redirect_is_the_reason_of_its_own_message_alone() {
        const URL: &str = "https://mcp.example.com/mcp";
        let mut watched = Watched {
            link: Box::new(Leads(true)),
            known: Arc::new(known(URL, None)),
            line: Line::new(&Url::parse(URL).unwrap(), &McpSends::default(), &[]),
            heard: Arc::default(),
            begun: false,
            flight: None,
            answer: None,
        };
        let call = Exchange::observe(false, async {
            for is_led in [true, false] {
                let message = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
                let told = watched.deliver(Outgoing::new(message.into(), vec![])).await;
                assert!(told.is_err());
                let refused = Exchange::current().unwrap().refused_redirect;
                let request = refused.map(|refused| refused.request);
                let led = is_led.then(|| Some("notifications/initialized".into()));
                assert_eq!(request, led);
            }
        });
        in_a_call(call).await;
    }

    /// While a message waits for its connection, others go out beside it.
    #[test]
    fn only_the_awaited_message_counts_as_sent() {
        let known = known("https://mcp.example.com/mcp", None);
        let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#;
        let sent = known.awaits(call);
        known.begins(Verb::Get, None);
        known.begins(Verb::Delete, None);
        known.begins(Verb::Post, None);
        known.begins(Verb::Post, Some("notifications/cancelled"));
        assert!(!sent.load(SeqCst));
        known.begins(Verb::Post, Some("tools/call"));
        assert!(sent.load(SeqCst));
        assert!(!known.awaits(call).load(SeqCst), "the next one");
        // The host cannot name this one.
        let sent = known.awaits("{");
        known.begins(Verb::Delete, None);
        assert!(!sent.load(SeqCst));
        known.begins(Verb::Post, None);
        assert!(sent.load(SeqCst));
    }

    /// The limit is on the whole message, which has one level more than what it holds.
    #[test]
    fn a_message_that_ob_cannot_read_counts_as_the_call() {
        let names = |message: &str| names_it(read(message).as_ref(), Some("tools/call"));
        let ping = |levels| {
            let (opens, closes) = ("[".repeat(levels), "]".repeat(levels));
            format!(r#"{{"id":1,"method":"ping","params":{opens}{closes}}}"#)
        };
        assert!(names(r#"{"id":1,"method":"tools/call"}"#));
        for other in [r#"{"id":1,"result":{}}"#, &ping(1), &ping(9_999)] {
            assert!(!names(other));
        }
        assert!(names(&ping(10_000)));
    }

    /// A server that never answers can go on saying things. ob keeps a few beginnings, each
    /// once and without the value that it sent, and says once that more came.
    #[tokio::test]
    async fn what_a_server_says_beside_a_call_does_not_grow() {
        const VALUE: &str = "made-up-token";
        let heard = Arc::new(Mutex::new(Heard::default()));
        let ears = Exchange::observe(false, async {
            Exchange::withhold([VALUE.to_owned()]);
            Ears {
                server: "https://notes.test/mcp".into(),
                mask: Exchange::credential_mask(),
                heard: heard.clone(),
            }
        });
        let ears = ears.await;
        for number in 0..1000 {
            let message = format!("{number} {VALUE} {}", "x".repeat(10_000));
            for _ in 0..2 {
                ears.hear(&Notice::StrayError {
                    message: message.clone(),
                });
                ears.hear(&Notice::Gap);
                ears.hear(&Notice::LeftTask {
                    task: number.to_string(),
                    status: None,
                    message: None,
                });
            }
        }
        let mut heard = locked(&heard);
        let (mut lines, mut tasks) = (vec![], 0);
        for told in std::mem::take(&mut heard.untold) {
            match told {
                Told::Line(line) => lines.push(line),
                Told::Task(_) => tasks += 1,
            }
        }
        assert_eq!((tasks, heard.tasks.len()), (STRAYS, STRAYS));
        let at = lines
            .iter()
            .position(|line| line.starts_with("more tasks may go on at"));
        lines.remove(at.unwrap());
        // The gap comes once as well.
        assert_eq!(lines.len(), STRAYS + 2, "{lines:?}");
        assert!(lines[0].contains("\"0 <masked> xxx"), "{lines:?}");
        assert!(lines.iter().all(|line| line.len() < 300), "{lines:?}");
        assert!(lines.iter().all(|line| !line.contains(VALUE)), "{lines:?}");
        let more = "sent more errors that name no request, and ob does not show them";
        assert!(lines[STRAYS + 1].ends_with(more), "{lines:?}");
        assert_eq!(heard.lines.len(), STRAYS + 3);
    }
}
