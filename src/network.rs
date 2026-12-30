//! ob's one network policy. Every URL ob reads on its own behalf goes through
//! here: a document argument (R1), an external schema a bundle embeds, and the
//! OAuth server a challenge names. Every read keeps the same rules:
//!
//! - one deadline, [`DEADLINE`], for a whole retrieval: connecting, every
//!   redirect and reading the body share it, as the SDK's discovery deadline
//!   bounds a whole attempt; a server that stalls or trickles fails the read
//!   with `cannot read <url>: it did not answer within 30 seconds` (exit 2)
//!   instead of holding the command;
//! - no credentials of ob's own, `User-Agent: ob/<version>`, the `Accept` of
//!   what is read, if it has one, and gzip or identity for a source
//!   description, identity for other reads;
//! - ob follows redirects itself, at most the SDK's ten, each `Location`
//!   resolved as an RFC 3986 reference, never from https to http and never to
//!   a URL ob would not fetch;
//! - the URI that served the body is returned, as the base of its relative
//!   references (RFC 3986 §5.1.3);
//! - a body is read to one byte past ob's document admission limit, as a
//!   file is: the SDK judges a document fetched as given, and finds a longer
//!   one undetermined; a longer schema is refused, as is a longer document
//!   at an origin, of which the SDK's discovery keeps nothing; a source
//!   description is read to one byte past the limit its kind supplies,
//!   for its reader to refuse a longer one;
//! - messages name a URL without its userinfo, query or fragment, which can
//!   hold a secret, and say where a redirect led; a document served by
//!   another host or port than the URL typed is warned of once, on success
//!   too, since what it says then comes from there;
//! - each hop follows the route ob selects ([`proxy`]). Loopback goes
//!   directly to its host. A proxy ob cannot use is refused before sending,
//!   and a failure to reach a proxy names it.
//!
//! A bare origin is looked up at /.well-known/openbindings through the SDK's
//! HTTP discovery; any other URL is fetched as given (R1).
//!
//! The client is reqwest, which the SDK's native discovery and the OpenAPI
//! kind's transport already use, so ob carries one HTTP stack. It sends a URL
//! in its WHATWG serialization, which may normalize dot segments and percent
//! escapes; RFC 9110 §4.2.3 lets any HTTP component do so, since equivalent
//! URIs identify the same resource. Identities and bases keep their RFC 3986
//! spelling, except for retrieved source descriptions, which store the wire URL.
use crate::{
    error,
    exit::Status,
    obi::{self, Unread},
    text,
};
use fluent_uri::{Uri, UriRef};
use openbindings::{DocumentValidation, VersionRefusal};
use openbindings_http_discovery::{
    self as discovery, CancellationToken, ClientOptions, DiscoveryOutcome, ErrorKind, Header,
    HttpResponse, RequestError, ResponseBody,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    future::Future,
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) mod address;
pub(crate) mod coding;
pub(crate) mod proxy;
use address::{HandedOut, Outside};
use proxy::Route;

/// How long one retrieval may take, from connecting to the last byte of the
/// body. A deadline of the command's own, such as `ob invoke --timeout`, can
/// end it sooner.
pub(crate) const DEADLINE: Duration = Duration::from_secs(30);
pub(crate) const USER_AGENT: &str = concat!("ob/", env!("CARGO_PKG_VERSION"));
const SCHEMA_ACCEPT: &str = "application/schema+json, application/json";
const FETCHABLE: &str = "ob fetches only http and https URLs without credentials";
/// Why ob does not fetch a text that is not a URL at all (STYLE S4).
const NOT_A_URL: &str = "it is not a valid URL; percent-encode the characters a URL cannot hold";
const SCHEMA_SIGN_IN: &str = "fetch the schema with a tool that can sign in and embed it under schemas with its URI as its $id";
use crate::kinds::Retrieval as DescriptionPolicy;

/// What a read is for: it decides the `Accept` header, which responses give
/// what was asked for, what a 404 means, how much of a body is read and
/// which hint follows a sign-in refusal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Purpose {
    Document,
    Schema,
    /// A built-in reader supplies the HTTP response it accepts.
    Description(&'static DescriptionPolicy),
}
impl Purpose {
    fn accept(self) -> Option<&'static str> {
        match self {
            Self::Document => Some(discovery::ACCEPT),
            Self::Schema => Some(SCHEMA_ACCEPT),
            Self::Description(policy) => policy.accept,
        }
    }
    /// The most of a body a read keeps: past it, a document or a
    /// description is returned with one byte more, for its reader to judge,
    /// and a schema is refused.
    fn limit(self) -> usize {
        match self {
            Self::Document | Self::Schema => crate::document_limits::BYTES,
            Self::Description(policy) => policy.limit,
        }
    }
}
/// A retrieved resource and the URI that served it, after any redirects: the
/// base for the body's relative references (RFC 3986 §5.1.3).
#[derive(Debug)]
pub(crate) struct Fetched {
    pub(crate) uri: String,
    pub(crate) bytes: Vec<u8>,
}

/// A direct retrieval and the redirects it followed.
#[derive(Debug)]
struct Retrieval {
    fetched: Fetched,
    media_type: String,
    redirects: usize,
    /// The size the final response's `Content-Length` gave its body, if it
    /// gave one.
    length: Option<u64>,
}
impl Retrieval {
    /// The warning a document read of `asked` gives when another host or
    /// port served it ([`moved`]). A schema ob bundle fetches gives none:
    /// bundle names each fetch.
    fn moved_from(&self, asked: &str) -> Option<String> {
        moved(asked, &self.fetched.uri, self.redirects)
    }
}

/// What a document URL held: its bytes as served, judged as a file's are,
/// and for an origin the well-known URL that answered.
pub(crate) struct Served {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) validation: Result<DocumentValidation, VersionRefusal>,
    pub(crate) endpoint: Option<String>,
    /// For an origin, the media type the well-known path served the document
    /// as, when it is not one HTTP Discovery names (DISC-S-02 asks for
    /// application/vnd.openbindings+json, and allows application/json);
    /// `Some("")` when the response named none.
    pub(crate) unnamed_media_type: Option<String>,
    /// The URL that answered, where a redirect led to it.
    pub(crate) redirected: Option<String>,
    /// The warning that another host or port served the document.
    moved: Option<String>,
    /// What answered, for the calls that the document leads to.
    pub(crate) by: Option<HandedOut>,
}
impl Served {
    /// The warnings a read gives, once per read in every command that reads
    /// a document by URL: that another host or port served it, and the
    /// media type of a discovery read.
    pub(crate) fn warnings(&self) -> impl Iterator<Item = String> {
        self.moved.clone().into_iter().chain(self.media_warning())
    }
    /// The warning a discovery read gives when the well-known path served
    /// the document as a media type HTTP Discovery does not name. No rule
    /// names one for a document at a URL of its own, so that gives none.
    fn media_warning(&self) -> Option<String> {
        let (media, endpoint) = (self.unnamed_media_type.as_ref()?, self.endpoint.as_ref()?);
        let served = if media.is_empty() {
            "with no media type".to_owned()
        } else {
            format!("as {media}")
        };
        Some(format!(
            "{} served the OBI {served}; HTTP Discovery (DISC-S-02) asks for application/vnd.openbindings+json, or application/json",
            text::public_url(endpoint)
        ))
    }
}
/// The warning that a document `asked` for was served, after `redirects`,
/// from `served` on another host or port (panel r14 item 31): what it says
/// comes from there, merge copies its sources and invoke sends calls where
/// it says. An upgrade from http to https on the same host, between the
/// default ports, moves nothing. Both URLs are shown as messages show one,
/// without the userinfo, query or fragment that can hold a secret.
fn moved(asked: &str, served: &str, redirects: usize) -> Option<String> {
    let (from, to) = (
        reqwest::Url::parse(asked).ok()?,
        reqwest::Url::parse(served).ok()?,
    );
    let upgrade = from.scheme() == "http"
        && to.scheme() == "https"
        && from.port().is_none()
        && to.port().is_none();
    if redirects == 0
        || from.host() == to.host()
            && (from.port_or_known_default() == to.port_or_known_default() || upgrade)
    {
        return None;
    }
    Some(redirected(asked, served, redirects))
}

fn redirected(asked: &str, served: &str, redirects: usize) -> String {
    let after = match redirects {
        1 => "a redirect".to_owned(),
        n => format!("{n} redirects"),
    };
    format!(
        "{} was served by {}, after {after}",
        text::public_url(asked),
        text::public_url(served)
    )
}

/// The media types HTTP Discovery names for the well-known path (DISC-S-02).
const DISCOVERY_MEDIA_TYPES: [&str; 2] = ["application/vnd.openbindings+json", "application/json"];
/// The response's media type when it is not one HTTP Discovery names: its
/// type and subtype, without parameters, in lowercase.
fn unnamed_media_type(headers: &[Header]) -> Option<String> {
    let essence = media_type(headers);
    (!DISCOVERY_MEDIA_TYPES.contains(&essence.as_str()))
        .then(|| text::visible(&essence).into_owned())
}

fn media_type(headers: &[Header]) -> String {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| {
            let value = String::from_utf8_lossy(&h.value);
            let essence = value.split(';').next().unwrap_or_default();
            essence.trim().to_ascii_lowercase()
        })
        .unwrap_or_default()
}

/// Why a URL could not be read: exit 2, except an origin that publishes no
/// OBI, a definite answer (exit 1, R1).
#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) reason: Reason,
    pub(crate) message: String,
    hint: Option<String>,
    purpose: Purpose,
    /// The HTTP status of the response it came to, when there was one.
    status: Option<u16>,
    retry_after: Option<Box<str>>,
}
#[derive(Debug)]
pub(crate) enum Reason {
    /// The URL answered 401 or 403. `place` names it as messages do.
    Gated {
        status: u16,
        place: String,
        bearer: bool,
    },
    /// The origin's well-known path answered 404.
    NotPublished,
    DocumentLimit,
    TimedOut,
    Proxy(ProxyFailure),
    Other(Unread),
}

/// What the selected proxy needs before it can carry the request.
#[derive(Debug)]
pub(crate) enum ProxyFailure {
    Unreachable(String),
    SignIn,
}

impl Failure {
    fn new(purpose: Purpose, reason: Reason, message: String) -> Self {
        Self {
            reason,
            message,
            purpose,
            status: None,
            retry_after: None,
            hint: None,
        }
    }
    fn other(purpose: Purpose, why: Unread, message: String) -> Self {
        Self::new(purpose, Reason::Other(why), message)
    }
    /// The failure of a response with `status`.
    fn answered(self, status: u16) -> Self {
        Self {
            status: Some(status),
            ..self
        }
    }
    fn record_retry_after<'a>(&mut self, headers: &[Header], urls: impl Iterator<Item = &'a str>) {
        if let Some(header) = headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("retry-after"))
            && let Some(value) = retry_after(&header.value, urls)
        {
            self.message
                .push_str(&format!(", Retry-After: {}", text::visible(&value.line())));
            self.retry_after = Some(value.text.into_boxed_str());
        }
    }

    fn description_hint(&self, url: &str) -> Option<String> {
        const FILE: &str = "give a file with --from FILE --location URL";
        let Purpose::Description(policy) = self.purpose else {
            return None;
        };
        let step = match (&self.reason, self.status) {
            (Reason::Proxy(ProxyFailure::Unreachable(address)), _) => {
                format!("check that the proxy at {address} is running")
            }
            (Reason::Proxy(ProxyFailure::SignIn), _) => return Some(policy.sign_in.to_owned()),
            (Reason::Other(Unread::Unreachable), _) => {
                let url = url::Url::parse(url).ok()?;
                format!(
                    "check that the service at {}:{} is running",
                    url.host_str()?,
                    url.port_or_known_default()?
                )
            }
            (Reason::Other(Unread::HttpStatus), Some(429 | 500..=599)) => {
                "the server reported an error; try again later".into()
            }
            (Reason::TimedOut, _) => "try again later".into(),
            (Reason::Other(Unread::HttpStatus), Some(403)) => {
                "check your access to the description".into()
            }
            (Reason::Other(Unread::NotFound), _)
            | (Reason::Other(Unread::HttpStatus), Some(400..=499)) => "check the URL".into(),
            _ => return None,
        };
        Some(format!("{step}, or {FILE}"))
    }

    fn timed_out(purpose: Purpose, place: &str, limit: Duration) -> Self {
        Self::new(purpose, Reason::TimedOut, unanswered(place, limit))
    }
}

/// A read that did not finish within its deadline, `limit` (STYLE S4):
/// `cannot read <place>: it did not answer within 30 seconds`.
pub(crate) fn unanswered(place: &str, limit: Duration) -> String {
    let (n, unit) = if limit.subsec_nanos() == 0 {
        (limit.as_secs(), "second")
    } else {
        (limit.as_millis() as u64, "millisecond")
    };
    let plural = if n == 1 { "" } else { "s" };
    format!("cannot read {place}: it did not answer within {n} {unit}{plural}")
}
/// A document ob could not read is ERR_DOCUMENT_UNREADABLE, or an origin
/// ERR_NO_OBI_PUBLISHED (R7). Description reads keep the document read
/// code and evidence. A schema ob bundle fetches has its own error context.
impl From<Failure> for obi::Problem {
    fn from(failure: Failure) -> Self {
        let read_step = match (&failure.purpose, &failure.reason) {
            (Purpose::Document, Reason::Proxy(ProxyFailure::Unreachable(address))) => {
                Some(format!(
                    "check that the proxy at {address} is running, or give ob a local document"
                ))
            }
            (
                Purpose::Document,
                Reason::NotPublished
                | Reason::Other(Unread::Redirect | Unread::NotFound | Unread::NotAUrl),
            ) => Some("give the document's final URL or a local document file".into()),
            (Purpose::Document, Reason::Other(Unread::HttpStatus))
                if failure.status == Some(403) =>
            {
                Some(format!(
                    "a sign-in may be needed, which ob does not supply: {}",
                    obi::HAND_OVER
                ))
            }
            (Purpose::Document, Reason::TimedOut | Reason::Other(_) | Reason::Proxy(_)) => Some(
                "check the service and retry the read, or give ob a readable local document".into(),
            ),
            (Purpose::Schema, Reason::Other(_) | Reason::TimedOut | Reason::Proxy(_)) => Some(
                "correct the reference URI or ask the schema publisher to restore a readable copy"
                    .into(),
            ),
            (Purpose::Description(_), Reason::Other(_)) if failure.hint.is_none() => {
                Some("give a readable description file with --from FILE --location URL".into())
            }
            _ => None,
        };
        let mut problem = match failure.reason {
            Reason::Gated { status, place, .. } => match failure.purpose {
                Purpose::Document => obi::gated(&place, status),
                Purpose::Schema => obi::gated_with_hint(&place, status, SCHEMA_SIGN_IN.to_owned()),
                Purpose::Description(policy) => {
                    obi::gated_with_hint(&place, status, policy.sign_in.to_owned())
                }
            },
            Reason::NotPublished => {
                obi::Problem::new(Status::No, "ERR_NO_OBI_PUBLISHED", failure.message)
            }
            Reason::DocumentLimit => {
                obi::unread(Unread::NotReadable, failure.status, failure.message)
                    .hint(openbindings_cli::text::DOCUMENT_LIMIT_HINT.to_owned())
            }
            Reason::TimedOut => obi::unread(Unread::Deadline, failure.status, failure.message),
            Reason::Proxy(ProxyFailure::SignIn)
                if matches!(failure.purpose, Purpose::Description(_)) =>
            {
                obi::unread(Unread::SignIn, Some(407), failure.message)
            }
            Reason::Proxy(_) => obi::unread(Unread::Unreachable, failure.status, failure.message),
            Reason::Other(why) => obi::unread(why, failure.status, failure.message),
        };
        problem.hints.extend(failure.hint.or(read_step));
        if let Purpose::Description(policy) = failure.purpose
            && failure.status == Some(406)
        {
            problem.details.push(coding::sent_accept(
                policy.accept.or(Some(coding::DEFAULT_ACCEPT)),
                Some(coding::ACCEPT),
            ));
        }
        if let Some(unread) = &mut problem.unread {
            unread.retry_after = failure.retry_after;
        }
        if failure.purpose == Purpose::Schema {
            problem.code = "";
        }
        problem
    }
}
impl From<Failure> for error::Error {
    fn from(failure: Failure) -> Self {
        obi::Problem::from(failure).into()
    }
}

/// A URL ob fetches: http or https, with a host and without userinfo.
pub(crate) fn checked_url(uri: &str) -> Result<Uri<&str>, Failure> {
    fetchable(uri).ok_or_else(|| unfetchable(uri, Purpose::Document))
}

/// The URL at which a document is asked for, as it is sent.
pub(crate) fn document_url(address: &str) -> Result<reqwest::Url, Failure> {
    let sent = wire(checked_url(address)?.as_str(), Purpose::Document)?;
    Ok(reqwest::Url::parse(&sent).expect("a URL's own text"))
}

/// Why ob does not fetch `uri`, a URL it was given: one of another scheme or
/// with credentials, or no http or https URL at all.
fn unfetchable(uri: &str, purpose: Purpose) -> Failure {
    let refused = Uri::parse(uri)
        .is_ok_and(|url| !web(&url) || url.authority().is_some_and(|a| a.userinfo().is_some()));
    let cause = if refused { FETCHABLE } else { NOT_A_URL };
    let shown = text::public_url(uri);
    // With one slash, `https:/user:password@host` is no URL, yet holds as much.
    let shown = text::without_userinfo(&shown);
    Failure::other(
        purpose,
        Unread::NotAUrl,
        format!("cannot fetch {shown}: {cause}"),
    )
}

/// Whether a URL's scheme is http or https.
fn web(url: &Uri<&str>) -> bool {
    let scheme = url.scheme().as_str();
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

fn fetchable(uri: &str) -> Option<Uri<&str>> {
    Uri::parse(uri).ok().filter(|url| {
        web(url)
            && url
                .authority()
                .is_some_and(|a| a.userinfo().is_none() && !a.host().is_empty())
    })
}

/// A bare origin, looked up at /.well-known/openbindings (R1): a URL whose
/// path is empty or `/` and that has no query or fragment.
pub(crate) fn is_origin(url: &str) -> bool {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    let resource = &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..];
    matches!(resource, "" | "/")
}

/// One connection pool per route and way to resolve names. Redirects are routed by the caller at
/// each hop. The HTTP client never chooses a proxy or follows a redirect.
#[derive(Default)]
pub(crate) struct Client {
    clients: RefCell<HashMap<(Route, Option<Outside>), reqwest::Client>>,
}

impl Client {
    /// For a request that an interface read from an address leads to, `from` is what
    /// handed that out, and the client connects to no address that is barred then.
    /// The caller has judged the URL itself.
    pub(crate) fn for_url(
        &self,
        url: &str,
        from: Option<&HandedOut>,
    ) -> Result<(reqwest::Client, Route), String> {
        let route = proxy::route(url)?;
        // The connection to a proxy is no call of the interface.
        let names = from.filter(|_| route == Route::Direct).and_then(|from| {
            let url = reqwest::Url::parse(url).ok()?;
            Some(from.resolver(&url))
        });
        let mut clients = self.clients.borrow_mut();
        let key = (route.clone(), names.clone());
        if let Some(client) = clients.get(&key) {
            return Ok((client.clone(), route));
        }
        let mut builder = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .no_proxy()
            .resolve_to_addrs(
                "localhost",
                &[
                    (Ipv4Addr::LOCALHOST, 0).into(),
                    (Ipv6Addr::LOCALHOST, 0).into(),
                ],
            )
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd();
        #[cfg(all(test, any(target_os = "macos", windows)))]
        if let Some(root) = crate::oauth_renewal::test_root() {
            builder = builder.tls_certs_only([root]);
        }
        if let Route::Proxy(endpoint) = &route {
            builder = builder.proxy(endpoint.proxy()?);
        }
        if let Some(names) = names {
            builder = builder.dns_resolver(Arc::new(names));
        }
        let client = builder.build().map_err(|e| {
            format!(
                "cannot start the HTTP client for {}: {}",
                text::public_url(url),
                transport(e).message
            )
        })?;
        clients.insert(key, client.clone());
        Ok((client, route))
    }
}

fn not_started(url: &str, purpose: Purpose, error: std::io::Error) -> Failure {
    Failure::other(
        purpose,
        Unread::Unreachable,
        format!(
            "cannot start the HTTP client for {}: {error}",
            text::public_url(url)
        ),
    )
}

/// Read a document URL (R1) within `limit`: an origin through the SDK's
/// discovery, any other URL as given.
pub(crate) async fn document(
    client: &Client,
    url: &str,
    limit: Duration,
) -> Result<Served, Failure> {
    #[cfg(test)]
    if std::env::var_os("OB_SERVICE_FIXTURE_HTTP").is_some() {
        return read_document(url, limit, |url, _| fixture::request(url)).await;
    }
    let hops = RefCell::default();
    let served = read_document(url, limit, |url, accept| {
        request(client, url, accept, false, Some(&hops))
    })
    .await?;
    let by = hops.into_inner();
    Ok(Served { by, ..served })
}

/// Fetch one resource as given, within `limit`.
pub(crate) async fn get(
    client: &Client,
    uri: &str,
    purpose: Purpose,
    limit: Duration,
) -> Result<Fetched, Failure> {
    retrieve(client, uri, purpose, limit)
        .await
        .map(|retrieval| retrieval.fetched)
}

async fn retrieve(
    client: &Client,
    uri: &str,
    purpose: Purpose,
    limit: Duration,
) -> Result<Retrieval, Failure> {
    #[cfg(test)]
    if std::env::var_os("OB_SERVICE_FIXTURE_HTTP").is_some() {
        return timed(uri, purpose, limit, |url, _| fixture::request(url)).await;
    }
    let hops = RefCell::default();
    timed(uri, purpose, limit, |url, accept| {
        request(
            client,
            url,
            accept,
            matches!(purpose, Purpose::Description(_)),
            (purpose == Purpose::Document).then_some(&hops),
        )
    })
    .await
}

/// The bytes and final URI of a description, its declared length, and any
/// warning that another host or port served it.
pub(crate) struct Description {
    pub(crate) media_type: String,
    pub(crate) redirected: Option<String>,
    pub(crate) fetched: Fetched,
    pub(crate) length: Option<u64>,
    pub(crate) moved: Option<String>,
}

/// What asynchronous work runs on. Dropped, Tokio's own would wait for a name lookup that
/// nobody can stop, however long that takes. This one leaves it behind.
pub(crate) struct Runtime(Option<tokio::runtime::Runtime>);
impl Runtime {
    pub(crate) fn new() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(Self(Some(runtime)))
    }
}
impl std::ops::Deref for Runtime {
    type Target = tokio::runtime::Runtime;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("only its drop takes it")
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// Reads for a command that does not otherwise run asynchronously: one
/// runtime and one client, started by the first URL and reused after it.
#[derive(Default)]
pub(crate) struct Session(Option<(Runtime, Client)>);
impl Session {
    fn started(&mut self, url: &str, purpose: Purpose) -> Result<&(Runtime, Client), Failure> {
        if self.0.is_none() {
            let runtime = Runtime::new().map_err(|e| not_started(url, purpose, e))?;
            self.0 = Some((runtime, Client::default()));
        }
        Ok(self.0.as_ref().expect("started"))
    }
    pub(crate) fn document(&mut self, url: &str) -> Result<Served, Failure> {
        let (runtime, client) = self.started(url, Purpose::Document)?;
        runtime.block_on(document(client, url, DEADLINE))
    }
    pub(crate) fn get(&mut self, uri: &str, purpose: Purpose) -> Result<Fetched, Failure> {
        let (runtime, client) = self.started(uri, purpose)?;
        runtime.block_on(get(client, uri, purpose, DEADLINE))
    }
    /// Read a description using the HTTP policy its reader supplied.
    pub(crate) fn description(
        &mut self,
        url: &str,
        policy: &'static DescriptionPolicy,
    ) -> Result<Description, Failure> {
        let (runtime, client) = self.started(url, Purpose::Description(policy))?;
        let retrieval = runtime.block_on(retrieve(
            client,
            url,
            Purpose::Description(policy),
            DEADLINE,
        ))?;
        Ok(Description {
            redirected: (retrieval.redirects != 0)
                .then(|| redirected(url, &retrieval.fetched.uri, retrieval.redirects)),
            moved: retrieval.moved_from(url),
            media_type: retrieval.media_type,
            length: retrieval.length,
            fetched: retrieval.fetched,
        })
    }
    /// A document URL's bytes as served, not judged, and the warning that
    /// another host or port served them.
    pub(crate) fn document_bytes(
        &mut self,
        url: &str,
    ) -> Result<(Vec<u8>, Option<String>), Failure> {
        let (runtime, client) = self.started(url, Purpose::Document)?;
        let retrieval = runtime.block_on(retrieve(client, url, Purpose::Document, DEADLINE))?;
        let moved = retrieval.moved_from(url);
        Ok((retrieval.fetched.bytes, moved))
    }
}

async fn read_document<B, F>(
    url: &str,
    limit: Duration,
    get: impl FnMut(String, Option<&'static str>) -> F,
) -> Result<Served, Failure>
where
    B: ResponseBody,
    F: Future<Output = Result<HttpResponse<B>, HopError>>,
{
    let purpose = Purpose::Document;
    if limit.is_zero() {
        return Err(Failure::timed_out(purpose, &text::public_url(url), limit));
    }
    if is_origin(url) {
        checked_url(url)?;
        return origin(url, limit, get).await;
    }
    let retrieval = timed(url, purpose, limit, get).await?;
    let moved = retrieval.moved_from(url);
    let bytes = retrieval.fetched.bytes;
    Ok(Served {
        validation: crate::document_limits::validate(&bytes),
        redirected: (retrieval.redirects != 0).then_some(retrieval.fetched.uri),
        moved,
        bytes: bytes.into(),
        endpoint: None,
        // No rule names a media type for a document at a URL of its own.
        unnamed_media_type: None,
        by: None,
    })
}

/// The URL ob was asked for and, after redirects, the URL that answered.
/// Either can carry a credential in its query, such as a ticket or a
/// presigned signature a server chose for its redirect target, so both are
/// shown without their query or fragment.
struct Hops {
    asked: String,
    last: String,
    redirects: usize,
    /// The status `last` answered, once it has.
    status: Option<u16>,
}
impl Hops {
    fn new(asked: &str) -> Self {
        Self {
            asked: asked.to_owned(),
            last: asked.to_owned(),
            redirects: 0,
            status: None,
        }
    }
    fn place(&self) -> String {
        let asked = text::public_url(&self.asked);
        let last = text::public_url(&self.last);
        match self.redirects {
            0 => asked.into_owned(),
            1 => format!("{asked} (after a redirect to {last})"),
            n => format!("{asked} (after {n} redirects, at {last})"),
        }
    }
    fn gated(&self, purpose: Purpose, status: u16, bearer: bool) -> Failure {
        let place = self.place();
        Failure::new(
            purpose,
            Reason::Gated {
                status,
                place: place.clone(),
                bearer,
            },
            format!("{place} asks for sign-in ({status}), which ob does not supply"),
        )
    }
}

/// A direct retrieval bounded by `limit`. The hops live outside the work, so
/// an expired deadline still says where the read had got to.
async fn timed<B, F>(
    uri: &str,
    purpose: Purpose,
    limit: Duration,
    get: impl FnMut(String, Option<&'static str>) -> F,
) -> Result<Retrieval, Failure>
where
    B: ResponseBody,
    F: Future<Output = Result<HttpResponse<B>, HopError>>,
{
    let hops = RefCell::new(Hops::new(uri));
    match tokio::time::timeout(limit, direct(uri, purpose, limit, &hops, get)).await {
        Ok(result) => result,
        Err(_) => {
            let hops = hops.borrow();
            Err(Failure {
                status: hops.status,
                ..Failure::timed_out(purpose, &hops.place(), limit)
            })
        }
    }
    .map_err(|mut failure| {
        failure.hint = failure.description_hint(&hops.borrow().last);
        failure
    })
}

async fn direct<B, F>(
    uri: &str,
    purpose: Purpose,
    limit: Duration,
    hops: &RefCell<Hops>,
    mut get: impl FnMut(String, Option<&'static str>) -> F,
) -> Result<Retrieval, Failure>
where
    B: ResponseBody,
    F: Future<Output = Result<HttpResponse<B>, HopError>>,
{
    let checked = checked_url(uri).map_err(|f| Failure { purpose, ..f })?;
    // A fragment never travels in a request.
    let mut prior = Vec::new();
    let mut current = checked.strip_fragment().to_owned().into_string();
    loop {
        let target = wire(&current, purpose)?;
        // A source stores the retrieval URL in the form the HTTP client used.
        // Schema and document readers retain their RFC 3986 base spelling.
        let served = matches!(purpose, Purpose::Description(_)).then(|| target.clone());
        let mut response = get(target, purpose.accept()).await.map_err(|e| {
            let place = hops.borrow().place();
            match e {
                HopError::Request(error) => unreadable(&place, purpose, limit, &error),
                HopError::Proxy { cause, failure } => Failure::new(
                    purpose,
                    Reason::Proxy(failure),
                    format!("cannot read {place}: {cause}"),
                ),
            }
        })?;
        let status = response.status;
        hops.borrow_mut().status = Some(status);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let next = follow(&hops.borrow(), purpose, &current, &response.headers)
                .map_err(|f| f.answered(status))?;
            drop(response);
            let mut hops = hops.borrow_mut();
            hops.redirects += 1;
            hops.last.clone_from(&next);
            hops.status = None;
            if purpose != Purpose::Schema {
                prior.push(current);
            }
            current = next;
            continue;
        }
        check_status(&hops.borrow(), purpose, status, &response.headers).map_err(
            |mut failure| {
                if purpose != Purpose::Schema && matches!(status, 429 | 500..=599) {
                    failure.record_retry_after(
                        &response.headers,
                        prior.iter().map(String::as_str).chain([current.as_str()]),
                    );
                }
                failure.answered(status)
            },
        )?;
        let length = response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
            .and_then(|h| std::str::from_utf8(&h.value).ok()?.trim().parse().ok());
        let place = hops.borrow().place();
        let decode_error = |message: &str| {
            let codings = response
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("content-encoding"))
                .map(|h| String::from_utf8_lossy(&h.value))
                .collect::<Vec<_>>()
                .join(", ");
            let message = format!(
                "{message}. {}",
                coding::unremoved(&crate::text::visible(&codings))
            );
            unreadable(
                &place,
                purpose,
                limit,
                &RequestError::new(ErrorKind::Decode, message),
            )
            .answered(status)
        };
        let layers = if matches!(purpose, Purpose::Description(_)) {
            coding::gzip_layers(
                response
                    .headers
                    .iter()
                    .filter(|h| h.name.eq_ignore_ascii_case("content-encoding"))
                    .map(|h| h.value.as_slice()),
            )
            .ok_or_else(|| decode_error(coding::UNSUPPORTED))?
        } else {
            0
        };
        let bytes = body(&place, purpose, limit, &mut response.body)
            .await
            .map_err(|f| f.answered(status))?;
        let bytes = coding::decode(bytes, layers, purpose.limit())
            .map_err(|_| decode_error(coding::INVALID_GZIP))?;
        // Content-Length on a coded response measures the wire bytes.
        let length = if layers == 0 { length } else { None };
        return Ok(Retrieval {
            fetched: Fetched {
                uri: served.unwrap_or(current),
                bytes,
            },
            media_type: media_type(&response.headers),
            redirects: hops.borrow().redirects,
            length,
        });
    }
}

/// The URL as the client sends it.
fn wire(uri: &str, purpose: Purpose) -> Result<String, Failure> {
    reqwest::Url::parse(uri).map(String::from).map_err(|_| {
        Failure::other(
            purpose,
            Unread::NotAUrl,
            format!(
                "cannot fetch {}: its URI cannot be sent in an HTTP request",
                text::public_url(uri)
            ),
        )
    })
}

/// The next hop of a redirect, or why ob does not follow it.
fn follow(
    hops: &Hops,
    purpose: Purpose,
    current: &str,
    headers: &[Header],
) -> Result<String, Failure> {
    let place = hops.place();
    let fail = |message: String| Failure::other(purpose, Unread::Redirect, message);
    let location = headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("location"))
        .and_then(|h| std::str::from_utf8(&h.value).ok())
        .and_then(|s| UriRef::parse(s).ok())
        .ok_or_else(|| {
            fail(format!(
                "{place} returned an invalid redirect with no usable Location"
            ))
        })?;
    let absolute = crate::schema::resource::resolve(current, location.strip_fragment().as_str())
        .ok_or_else(|| fail(format!("{place} returned a redirect ob cannot resolve")))?;
    // The target is the server's; it may carry a secret, so it is not shown.
    let target = fetchable(&absolute).ok_or_else(|| {
        fail(format!(
            "{place} redirected to a URL ob does not fetch; {FETCHABLE}"
        ))
    })?;
    if current
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("https:"))
        && !target.scheme().as_str().eq_ignore_ascii_case("https")
    {
        return Err(fail(format!(
            "{place} redirected to {}; ob does not follow a redirect from https to http",
            text::public_url(target.as_str())
        )));
    }
    if hops.redirects == discovery::MAX_REDIRECTS {
        return Err(fail(format!(
            "{} redirected more than {} times",
            text::public_url(&hops.asked),
            discovery::MAX_REDIRECTS
        )));
    }
    Ok(target.as_str().to_owned())
}

/// Mask a description request's query and proxy credentials on every hop.
fn retry_after<'a>(
    value: &[u8],
    urls: impl Iterator<Item = &'a str>,
) -> Option<crate::kinds::Shown> {
    use crate::kinds::{FIELD_SHOWN, Shown, credential_parts, mask_forms};
    let mut values = Vec::new();
    let mut credentials = Vec::new();
    for url in urls {
        query_values(url, &mut values);
        if let Ok(Route::Proxy(endpoint)) = proxy::route(url)
            && let Some(auth) = endpoint.auth.as_ref().and_then(|a| a.to_str().ok())
        {
            credentials.extend(credential_parts(auth).into_iter().map(|v| v.into_owned()));
        }
    }
    let forms: Vec<_> = values
        .iter()
        .chain(&credentials)
        .flat_map(|s| mask_forms(s))
        .collect();
    Shown::of(value, &forms, FIELD_SHOWN)
}

pub(crate) fn query_values(target: &str, values: &mut Vec<String>) {
    if let Some((_, query)) = target.split_once('?') {
        let query = query.split_once('#').map_or(query, |(query, _)| query);
        for pair in query.split('&') {
            sent_pair(values, pair);
        }
    }
}

/// Keep a sent query or cookie value in its wire and decoded forms.
pub(crate) fn sent_pair(values: &mut Vec<String>, pair: &str) {
    let value = pair.split_once('=').map_or(pair, |(_, value)| value);
    if !value.is_empty() {
        let decoded = percent_encoding::percent_decode_str(value).decode_utf8_lossy();
        if decoded != value {
            values.push(decoded.into_owned());
        }
        values.push(value.to_owned());
    }
}

fn access_failure(hops: &Hops, purpose: Purpose, status: u16, headers: &[Header]) -> Failure {
    let mut schemes = headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("www-authenticate"))
        .flat_map(|header| challenge_schemes(&header.value))
        .peekable();
    // A 403 can refuse a caller that did sign in. Only the reader of a
    // description says how to answer its challenge.
    let asks = match purpose {
        Purpose::Document => false,
        Purpose::Description(_) => schemes.peek().is_some(),
        Purpose::Schema => true,
    };
    if status == 401 || asks {
        hops.gated(
            purpose,
            status,
            schemes.any(|scheme| scheme.eq_ignore_ascii_case(b"bearer")),
        )
    } else {
        Failure::other(
            purpose,
            Unread::HttpStatus,
            format!("{} refused access (HTTP {status})", hops.place()),
        )
    }
    .answered(status)
}

fn check_status(
    hops: &Hops,
    purpose: Purpose,
    status: u16,
    headers: &[Header],
) -> Result<(), Failure> {
    if matches!(status, 401 | 403) {
        return Err(access_failure(hops, purpose, status, headers));
    }
    // R1: a URL other than an origin that answers 404 is not found, like a
    // missing file. A description names the response for its author.
    if purpose != Purpose::Schema && status == 404 {
        let message = if matches!(purpose, Purpose::Description(_)) {
            format!("{} answered HTTP {status}", hops.place())
        } else {
            format!("{} does not exist", hops.place())
        };
        return Err(Failure::other(purpose, Unread::NotFound, message));
    }
    if let Purpose::Description(policy) = purpose
        && status != policy.status
    {
        let why = if (200..300).contains(&status) {
            policy.status_hint
        } else {
            ""
        };
        return Err(Failure::other(
            purpose,
            Unread::HttpStatus,
            format!("{} answered HTTP {status}{why}", hops.place()),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(Failure::other(
            purpose,
            Unread::HttpStatus,
            format!("{} answered HTTP {status}", hops.place()),
        ));
    }
    Ok(())
}

/// A comma outside a quoted string starts either a new challenge or an
/// auth-param. Only the latter has an equals sign after its first token.
fn challenge_schemes(value: &[u8]) -> impl Iterator<Item = &[u8]> {
    let (mut quoted, mut escaped) = (false, false);
    value
        .split(move |&byte| {
            if escaped {
                escaped = false;
            } else if quoted && byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = !quoted;
            }
            !quoted && byte == b','
        })
        .filter_map(|part| {
            let part = part.trim_ascii_start();
            let end = part
                .iter()
                .position(|byte| byte.is_ascii_whitespace() || *byte == b'=')
                .unwrap_or(part.len());
            let (scheme, rest) = part.split_at(end);
            (!scheme.is_empty()
                && scheme.iter().all(|&byte| {
                    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&byte)
                })
                && !rest.trim_ascii_start().starts_with(b"="))
            .then_some(scheme)
        })
}

/// The body, read to at most one byte past the purpose's limit. A
/// document's bytes are returned, as a file's are ([`obi::admitted`]), so
/// the SDK judges a longer one by that byte (byte-limit), and so are a
/// description's, which its reader refuses; a schema past the limit is
/// refused.
async fn body(
    place: &str,
    purpose: Purpose,
    deadline: Duration,
    body: &mut impl ResponseBody,
) -> Result<Vec<u8>, Failure> {
    let limit = purpose.limit();
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let n = body
            .read(&mut buffer)
            .await
            .map_err(|e| unreadable(place, purpose, deadline, &e))?;
        if n == 0 {
            return Ok(bytes);
        }
        let read = buffer.get(..n).ok_or_else(|| {
            Failure::other(
                purpose,
                Unread::Unreachable,
                format!("cannot read {place}: the response broke off"),
            )
        })?;
        bytes.extend_from_slice(&read[..n.min(limit + 1 - bytes.len())]);
        if bytes.len() > limit {
            return match purpose {
                Purpose::Document | Purpose::Description(_) => Ok(bytes),
                Purpose::Schema => Err(too_large(place, purpose)),
            };
        }
    }
}

/// A body past ob's document admission limit, said in the limit's own
/// words (STYLE S4).
fn too_large(place: &str, purpose: Purpose) -> Failure {
    let passed = crate::findings::admission_limit("byte-limit").expect("the byte limit's code");
    Failure::new(
        purpose,
        if matches!(purpose, Purpose::Document) {
            Reason::DocumentLimit
        } else {
            Reason::Other(Unread::NotReadable)
        },
        format!("cannot read {place}: it {} {}", passed.passes, passed.limit),
    )
}

/// A failed request or body read. ob's client has no deadline of its own,
/// so a timeout is the retrieval's, `limit`.
fn unreadable(place: &str, purpose: Purpose, limit: Duration, error: &RequestError) -> Failure {
    if error.kind == ErrorKind::Timeout {
        return Failure::timed_out(purpose, place, limit);
    }
    let why = match error.kind {
        ErrorKind::Decode => Unread::NotReadable,
        ErrorKind::RedirectPolicy => Unread::Redirect,
        _ => Unread::Unreachable,
    };
    Failure::other(
        purpose,
        why,
        format!("cannot read {place}: {}", error.message),
    )
}

/// An origin, through the SDK's discovery: it requests the well-known path,
/// follows redirects by the companion's rules and judges the body.
async fn origin<B, F>(
    url: &str,
    limit: Duration,
    mut get: impl FnMut(String, Option<&'static str>) -> F,
) -> Result<Served, Failure>
where
    B: ResponseBody,
    F: Future<Output = Result<HttpResponse<B>, HopError>>,
{
    let purpose = Purpose::Document;
    let options = ClientOptions {
        allow_http: true,
        max_document_bytes: crate::document_limits::BYTES,
        json_limits: Some(crate::document_limits::json()),
        timeout: Some(limit),
    };
    let fail = |why: Unread, message: String| Failure::other(purpose, why, message);
    let endpoint = options
        .endpoint(url)
        .map_err(|_| unfetchable(url, purpose))?;
    let (mut requests, mut last) = (0usize, endpoint.clone());
    let response_headers = RefCell::new(Vec::new());
    let mut urls = Vec::new();
    let result = discovery::discover(
        url,
        &options,
        &CancellationToken::new(),
        &Clock(Instant::now()),
        |r| {
            requests += 1;
            last.clone_from(&r.url);
            urls.push(r.url.clone());
            response_headers.borrow_mut().clear();
            let response = get(r.url, Some(r.accept));
            let headers = &response_headers;
            async move {
                let response = response.await.map_err(HopError::into_request_error)?;
                if matches!(response.status, 401 | 403 | 429 | 500..=599) {
                    headers.borrow_mut().clone_from(&response.headers);
                }
                Ok(response)
            }
        },
    )
    .await
    .map_err(|e| {
        fail(
            Unread::Unreachable,
            format!("cannot read {}: {e}", text::public_url(url)),
        )
    })?;
    let answered = result.metadata.as_ref().map(|m| m.status);
    let hops = Hops {
        asked: endpoint.clone(),
        last,
        redirects: requests.saturating_sub(1),
        status: answered,
    };
    // Before any response, the origin as given is all there is to name.
    let place = if result.metadata.is_some() {
        hops.place()
    } else {
        text::public_url(url).into_owned()
    };
    // A failure after a response says the status it answered.
    let after = |failure: Failure| Failure {
        status: answered,
        ..failure
    };
    let validation = match result.outcome {
        DiscoveryOutcome::Found { document } => document.document().validate(),
        DiscoveryOutcome::NonConformant { validation }
        | DiscoveryOutcome::Undetermined { validation } => Ok(validation),
        DiscoveryOutcome::VersionRefused { refusal } => Err(refusal),
        DiscoveryOutcome::UnsupportedNativeReferences => {
            return Err(after(fail(
                Unread::NotReadable,
                format!(
                    "cannot read {place}: HTTP discovery does not support OBIs with native references"
                ),
            )));
        }
        DiscoveryOutcome::Absent => {
            // R1's sentence, then what was asked and what it answered, so the
            // reader can tell a missing OBI from a wrong origin.
            return Err(Failure::new(
                purpose,
                Reason::NotPublished,
                format!(
                    "no OBI is published at {}: its well-known path {} answered 404 Not Found",
                    text::public_url(url),
                    hops.place()
                ),
            ));
        }
        DiscoveryOutcome::Gated => {
            return Err(access_failure(
                &hops,
                purpose,
                answered.unwrap_or(401),
                &response_headers.borrow(),
            ));
        }
        DiscoveryOutcome::HttpStatus => {
            let status = answered.unwrap_or(0);
            let mut failure = after(fail(
                Unread::HttpStatus,
                format!("{place} answered HTTP {status}"),
            ));
            failure.record_retry_after(&response_headers.borrow(), urls.iter().map(String::as_str));
            return Err(failure);
        }
        // The SDK's discovery publishes no part of a body past the limit,
        // which it was given as `max_document_bytes`.
        DiscoveryOutcome::BodyLimit { .. } => return Err(after(too_large(&place, purpose))),
        DiscoveryOutcome::Timeout => {
            return Err(after(Failure::timed_out(purpose, &place, limit)));
        }
        DiscoveryOutcome::TransportError { error } | DiscoveryOutcome::BodyError { error } => {
            // The SDK refused a redirect: say why, as a direct read does.
            if error.kind == ErrorKind::RedirectPolicy
                && let Some(m) = &result.metadata
                && let Some(at) = &m.final_url
                && let Err(refusal) = follow(&hops, purpose, at, &m.headers)
            {
                return Err(refusal.answered(m.status));
            }
            return Err(after(unreadable(&place, purpose, limit, &error)));
        }
        _ => {
            return Err(after(fail(
                Unread::NotReadable,
                format!("cannot read {place}: discovery returned no readable document"),
            )));
        }
    };
    let bytes = result.body.ok_or_else(|| {
        after(fail(
            Unread::NotReadable,
            format!("cannot read {place}: the discovered document has no body"),
        ))
    })?;
    Ok(Served {
        bytes,
        validation,
        moved: moved(url, &hops.last, hops.redirects),
        redirected: (hops.redirects != 0).then(|| hops.last.clone()),
        endpoint: Some(endpoint),
        unnamed_media_type: result
            .metadata
            .as_ref()
            .and_then(|m| unnamed_media_type(&m.headers)),
        by: None,
    })
}

struct Clock(Instant);
impl discovery::DiscoveryTimer for Clock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    async fn sleep_until(&self, deadline: Duration) {
        tokio::time::sleep(deadline.saturating_sub(self.0.elapsed())).await;
    }
}

/// The SDK takes a RequestError for discovery. Direct reads also keep
/// which failures came from the proxy selected for this hop.
enum HopError {
    Request(RequestError),
    Proxy {
        cause: String,
        failure: ProxyFailure,
    },
}

impl From<RequestError> for HopError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}

impl HopError {
    fn into_request_error(self) -> RequestError {
        match self {
            Self::Request(error) => error,
            Self::Proxy { cause, .. } => RequestError::new(ErrorKind::Network, cause),
        }
    }

    fn proxy_sign_in(proxy: &proxy::Endpoint) -> Self {
        Self::Proxy {
            cause: format!(
                "the proxy {} asks for sign-in (407), which ob does not supply",
                proxy.authority()
            ),
            failure: ProxyFailure::SignIn,
        }
    }
}

/// One hop on the route ob selects for this URL. `last` is what answered the hop
/// before it, where the read is of a document. A person gave the address of the first
/// one, and nobody outside may lead ob from there to this computer or into a private
/// network.
async fn request(
    client: &Client,
    url: String,
    accept: Option<&'static str>,
    description: bool,
    last: Option<&RefCell<Option<HandedOut>>>,
) -> Result<HttpResponse<Body>, HopError> {
    let from = last.and_then(|last| last.borrow().clone());
    let from = from.filter(|from| !from.is_inside());
    let parsed = reqwest::Url::parse(&url).ok();
    let (client, route) = client
        .for_url(&url, from.as_ref())
        .map_err(|cause| RequestError::new(ErrorKind::Other, cause))?;
    // A redirect chooses the next destination. Only a direct connection
    // uses our resolver, so judge the route before sending the request.
    if let Some(barred) = from
        .as_ref()
        .zip(parsed.as_ref())
        .and_then(|(from, url)| from.bars_on(url, &route))
    {
        let cause = format!("ob follows no redirect from outside to an address {barred}");
        return Err(RequestError::new(ErrorKind::RedirectPolicy, cause).into());
    }
    let mut request = client.get(&url).header(
        reqwest::header::ACCEPT_ENCODING,
        if description {
            coding::ACCEPT
        } else {
            "identity"
        },
    );
    if let Some(accept) = accept {
        request = request.header(reqwest::header::ACCEPT, accept);
    }
    // Preserve the previous hop's status until this one can start.
    crate::service::invocation_checkpoint().await;
    crate::service::document_read_status(None);
    let response = request.send().await.map_err(|error| {
        if let Route::Proxy(proxy) = &route
            && let Some(failure) = unreached(proxy, &error)
        {
            return failure;
        }
        transport(error).into()
    })?;
    crate::service::document_read_status(Some(response.status().as_u16()));
    if let Some((last, url)) = last.zip(parsed.as_ref()) {
        // Through a proxy, the connection is to the proxy.
        let peer = response.remote_addr().filter(|_| route == Route::Direct);
        last.replace(HandedOut::by(url, peer.map(|peer| peer.ip())));
    }
    if description
        && response.status() == reqwest::StatusCode::PROXY_AUTHENTICATION_REQUIRED
        && let Route::Proxy(proxy) = &route
    {
        return Err(HopError::proxy_sign_in(proxy));
    }
    if !description
        && response.status().is_success()
        && coding::gzip_layers(
            response
                .headers()
                .get_all(reqwest::header::CONTENT_ENCODING)
                .iter()
                .map(|v| v.as_bytes()),
        ) != Some(0)
    {
        let encodings = response
            .headers()
            .get_all(reqwest::header::CONTENT_ENCODING)
            .iter()
            .map(|h| String::from_utf8_lossy(h.as_bytes()))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(RequestError::new(
            ErrorKind::Decode,
            format!(
                "the response has Content-Encoding {}, which ob does not decode here",
                text::visible(&encodings)
            ),
        )
        .into());
    }
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| Header::new(k.as_str(), v.as_bytes()))
        .collect();
    Ok(HttpResponse {
        status: response.status().as_u16(),
        headers,
        final_url: Some(url),
        body: Body {
            response,
            chunk: Default::default(),
        },
    })
}

struct Body {
    response: reqwest::Response,
    chunk: std::io::Cursor<Vec<u8>>,
}
impl ResponseBody for Body {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, RequestError> {
        use std::io::Read;
        loop {
            let count = self
                .chunk
                .read(buf)
                .map_err(|_| RequestError::new(ErrorKind::Other, "the response broke off"))?;
            if count > 0 {
                return Ok(count);
            }
            let Some(chunk) = self.response.chunk().await.map_err(transport)? else {
                return Ok(0);
            };
            self.chunk = std::io::Cursor::new(chunk.to_vec());
        }
    }
}

/// Why a request failed, in plain words where the cause is a known one
/// (STYLE S4: `cannot read <url>: the connection was refused`), otherwise
/// the innermost cause's own reason, never the client's own text, which
/// repeats the URL with its query.
pub(crate) fn transport(error: reqwest::Error) -> RequestError {
    let mut innermost = None;
    let mut plain = None;
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        innermost = Some(cause);
        if cause.is::<address::LeadsInside>() {
            // The client around it says that the name could not be resolved.
            plain = Some(address::NAME_LEADS_INSIDE);
            break;
        }
        plain = plain.or_else(|| plain_reason(cause));
        source = cause.source();
    }
    let reason = plain.map(str::to_owned).unwrap_or_else(|| {
        innermost.map_or_else(
            || "the HTTP client returned no transport reason".to_owned(),
            |cause| text::visible(&cause.to_string()).into_owned(),
        )
    });
    let kind = if error.is_timeout() {
        ErrorKind::Timeout
    } else if error.is_body() || error.is_decode() {
        ErrorKind::Decode
    } else {
        ErrorKind::Network
    };
    RequestError::new(kind, reason)
}

/// A request through a proxy that failed before the proxy carried it, in
/// words that name the proxy: the connection the client makes is to the
/// proxy, so a refused or unreachable one is the proxy's, as is a tunnel the
/// proxy would not open for an https URL, which hyper-util reports in these
/// words of its own. A failed TLS handshake is the URL's host's, through
/// the tunnel.
fn unreached(endpoint: &proxy::Endpoint, error: &reqwest::Error) -> Option<HopError> {
    if !error.is_connect() {
        return None;
    }
    let proxy = endpoint.authority();
    let refused = || format!("the proxy {proxy} refused the connection");
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let reason = match cause.to_string().as_str() {
            "tunnel error: unsuccessful" => Some(refused()),
            "tunnel error: proxy authorization required" => {
                return Some(HopError::proxy_sign_in(endpoint));
            }
            _ => match plain_reason(cause) {
                Some(REFUSED) => Some(refused()),
                Some(UNSECURED | UNVERIFIED) => return None,
                Some(reason) => Some(format!("the proxy {proxy} could not be reached: {reason}")),
                None => None,
            },
        };
        if let Some(reason) = reason {
            return Some(HopError::Proxy {
                cause: reason,
                failure: ProxyFailure::Unreachable(endpoint.host_port()),
            });
        }
        source = cause.source();
    }
    None
}

const REFUSED: &str = "the connection was refused";
const UNSECURED: &str = "the secure connection could not be set up";
const UNVERIFIED: &str = "its certificate could not be verified";

/// A cause in plain words: an OS reason by its kind; a failed TLS handshake,
/// which the TLS library reports as its own error, or as "tls handshake
/// eof" when the server closes the connection during it; and a failed host
/// name lookup, which the HTTP client reports as a "dns error" around the
/// resolver's own text. An I/O error keeps the error it wraps out of its
/// sources, and the client wraps a TLS failure in one, so that is read too.
fn plain_reason(cause: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    use std::io::ErrorKind::*;
    if let Some(tls) = cause.downcast_ref::<rustls::Error>() {
        return Some(match tls {
            rustls::Error::InvalidCertificate(_) => UNVERIFIED,
            _ => UNSECURED,
        });
    }
    if let Some(io) = cause.downcast_ref::<std::io::Error>() {
        let wrapped = io
            .get_ref()
            .map(|e| e as &(dyn std::error::Error + 'static));
        if let Some(reason) = wrapped.and_then(plain_reason) {
            return Some(reason);
        }
        return match io.kind() {
            ConnectionRefused => Some(REFUSED),
            ConnectionReset => Some("the connection was reset"),
            ConnectionAborted => Some("the connection was aborted"),
            NetworkUnreachable => Some("the network is unreachable"),
            HostUnreachable => Some("the host is unreachable"),
            AddrNotAvailable => Some("the address is not available"),
            UnexpectedEof if io.to_string() == "tls handshake eof" => Some(UNSECURED),
            _ => None,
        };
    }
    (cause.to_string() == "dns error").then_some("the host name could not be resolved")
}

#[cfg(test)]
#[path = "../tests/support/service_transport.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::{Ready, ready},
        io::{Cursor, Read},
    };

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    struct Bytes(Cursor<Vec<u8>>);
    impl ResponseBody for Bytes {
        async fn read(&mut self, dst: &mut [u8]) -> Result<usize, RequestError> {
            Ok(self.0.read(dst).unwrap())
        }
    }
    #[test]
    fn a_refused_discovery_configuration_names_the_origin_and_local_read() {
        let failure = runtime()
            .block_on(origin("https://example.test", Duration::ZERO, |_, _| {
                ready(Ok(response(200, None, b"{}")))
            }))
            .err()
            .unwrap();
        let problem = obi::Problem::from(failure);
        assert!(
            problem.message.contains("https://example.test") && problem.message.contains("timeout"),
            "{}",
            problem.message
        );
        assert!(
            problem
                .hints
                .iter()
                .any(|h| h.contains("readable local document"))
        );
    }
    fn response(status: u16, location: Option<&str>, body: &[u8]) -> HttpResponse<Bytes> {
        HttpResponse {
            final_url: None,
            status,
            headers: location
                .map(|l| vec![Header::new("Location", l)])
                .unwrap_or_default(),
            body: Bytes(Cursor::new(body.to_vec())),
        }
    }
    fn answered(r: HttpResponse<Bytes>) -> Ready<Result<HttpResponse<Bytes>, HopError>> {
        ready(Ok(r))
    }

    fn fetch(
        uri: &str,
        purpose: Purpose,
        get: impl FnMut(String, Option<&'static str>) -> Ready<Result<HttpResponse<Bytes>, HopError>>,
    ) -> Result<Fetched, Failure> {
        runtime()
            .block_on(timed(uri, purpose, DEADLINE, get))
            .map(|retrieval| retrieval.fetched)
    }

    #[test]
    fn get_sends_the_wire_form_follows_redirects_and_returns_the_rfc_3986_base() {
        let mut sent = vec![];
        let result = fetch(
            "https://E.test/a/date.json?x=%2f#date",
            Purpose::Schema,
            |target, accept| {
                assert_eq!(accept, Some(SCHEMA_ACCEPT));
                sent.push(target);
                answered(match sent.len() {
                    1 => response(307, Some("https://other.test/assets/%2E%2E/x/?z=1"), b""),
                    2 => response(302, Some("current.json#part"), b""),
                    _ => response(200, None, b"false"),
                })
            },
        )
        .unwrap();
        // The client sends the WHATWG serialization (RFC 9110 §4.2.3); the
        // fragment never travels.
        assert_eq!(
            sent,
            [
                "https://e.test/a/date.json?x=%2f",
                "https://other.test/x/?z=1",
                "https://other.test/x/current.json",
            ]
        );
        assert_eq!(result.bytes, b"false");
        // The URI that served the body is its base (RFC 3986 §5.1.3), in
        // its RFC 3986 spelling.
        assert_eq!(
            result.uri,
            "https://other.test/assets/%2E%2E/x/current.json"
        );
    }

    #[test]
    fn http_status_and_redirect_failures_never_copy_response_bodies_or_credentials() {
        for (status, redirect) in [
            (401, None),
            (403, None),
            (404, None),
            (500, None),
            (301, Some("file:///secret")),
            (302, Some("https://owner:secret@test/x")),
            (308, None),
        ] {
            let mut n = 0;
            let error = fetch("http://test/r", Purpose::Schema, |_, _| {
                n += 1;
                answered(response(status, redirect, b"secret"))
            })
            .unwrap_err();
            assert_eq!(n, 1);
            assert!(!error.message.contains("secret"));
            let problem = obi::Problem::from(error);
            assert_eq!(problem.status.code(), 2);
            if status == 401 || status == 403 {
                assert!(problem.message.contains(&status.to_string()));
                assert_eq!(problem.hints, [SCHEMA_SIGN_IN]);
            }
        }
    }

    // Review (rv-schema) M3: a schema referenced over https is never read
    // over plain http, as the SDK's discovery always refuses that hop.
    #[test]
    fn review_an_https_to_http_redirect_is_refused_before_the_second_request() {
        let mut n = 0;
        let error = fetch("https://test/schema.json", Purpose::Schema, |_, _| {
            n += 1;
            answered(response(
                302,
                Some("http://test/plain.json?private=1"),
                b"{}",
            ))
        })
        .unwrap_err();
        assert_eq!(n, 1, "the plain-HTTP hop was requested");
        assert_eq!(
            error.message,
            "https://test/schema.json redirected to http://test/plain.json; ob does not follow a redirect from https to http"
        );
    }

    // Review (rv-schema) m1: a failed acquisition names the URI it was for;
    // a bundle can fetch many.
    #[test]
    fn review_too_many_redirects_names_the_requested_uri() {
        let mut n = 0;
        let error = fetch("http://test/loop.json", Purpose::Schema, |_, _| {
            n += 1;
            answered(response(302, Some("/loop.json"), b""))
        })
        .unwrap_err();
        assert_eq!(n, 11, "ob follows the SDK's ten redirects");
        assert_eq!(
            error.message,
            "http://test/loop.json redirected more than 10 times"
        );
    }

    /// A body that never ends.
    struct Stalled;
    impl ResponseBody for Stalled {
        async fn read(&mut self, _: &mut [u8]) -> Result<usize, RequestError> {
            std::future::pending().await
        }
    }

    // Review (rv-schema) M2: the deadline covers the body read too, and
    // after a redirect it says where the read had got to.
    #[test]
    fn a_response_whose_body_never_ends_times_out_naming_the_uri() {
        let mut n = 0;
        let retrieval = timed(
            "http://test/slow.json?private=1",
            Purpose::Schema,
            Duration::from_millis(20),
            |_, _| {
                n += 1;
                ready(Ok(if n == 1 {
                    HttpResponse {
                        final_url: None,
                        status: 302,
                        headers: vec![Header::new("Location", "/slower.json?private=2")],
                        body: Stalled,
                    }
                } else {
                    HttpResponse {
                        final_url: None,
                        status: 200,
                        headers: vec![],
                        body: Stalled,
                    }
                }))
            },
        );
        let error = runtime().block_on(retrieval).unwrap_err();
        assert!(matches!(error.reason, Reason::TimedOut));
        // e2e7 ci F12: a read failure in STYLE S4's words, naming the
        // deadline the read was given.
        assert_eq!(
            error.message,
            "cannot read http://test/slow.json (after a redirect to http://test/slower.json): it did not answer within 20 milliseconds"
        );
    }

    #[test]
    fn description_recovery_uses_the_deadline_and_the_services_default_port() {
        let purpose = Purpose::Description(description_policy());
        for (url, want) in [
            ("http://test/d", "test:80"),
            ("https://[::1]/d", "[::1]:443"),
        ] {
            let refused = Failure::other(purpose, Unread::Unreachable, String::new());
            assert_eq!(
                refused.description_hint(url).unwrap(),
                format!(
                    "check that the service at {want} is running, or give a file with --from FILE --location URL"
                )
            );
        }
        let timeout = runtime()
            .block_on(timed(
                "https://test/slow",
                purpose,
                Duration::from_millis(5),
                |_, _| std::future::pending::<Result<HttpResponse<Stalled>, HopError>>(),
            ))
            .unwrap_err();
        assert_eq!(
            obi::Problem::from(timeout).hints,
            ["try again later, or give a file with --from FILE --location URL"]
        );
    }

    #[test]
    fn a_deadline_reads_in_whole_seconds_or_milliseconds() {
        assert_eq!(
            unanswered("https://test/x", DEADLINE),
            "cannot read https://test/x: it did not answer within 30 seconds"
        );
        assert_eq!(
            unanswered("https://test/x", Duration::from_secs(1)),
            "cannot read https://test/x: it did not answer within 1 second"
        );
        assert_eq!(
            unanswered("https://test/x", Duration::from_millis(1500)),
            "cannot read https://test/x: it did not answer within 1500 milliseconds"
        );
    }

    #[test]
    fn a_schema_past_the_document_size_limit_is_refused_in_the_limits_words() {
        let big = vec![b' '; crate::document_limits::BYTES + 1];
        let error = fetch("https://test/schema", Purpose::Schema, |_, _| {
            answered(response(200, None, &big))
        })
        .unwrap_err();
        assert_eq!(
            error.message,
            "cannot read https://test/schema: it exceeds the admission limit of 72 MiB (75,497,472 bytes)"
        );
        assert_eq!(obi::Problem::from(error).status.code(), 2);
    }

    // e2e7 ci F2, C3: a document fetched by URL is admitted as a file is,
    // to one byte past the limit, and the SDK finds a longer one
    // undetermined (byte-limit), not unreadable.
    #[test]
    fn a_document_past_the_size_limit_is_judged_as_a_file_is() {
        let limit = crate::document_limits::BYTES;
        let mut big = br#"{"openbindings":"0.2.0","description":""#.to_vec();
        big.resize(limit + 4096, b'x');
        big.extend_from_slice(br#"","operations":{}}"#);
        let served = runtime()
            .block_on(read_document(
                "https://test/huge.obi.json",
                DEADLINE,
                |_, _| answered(response(200, None, &big)),
            ))
            .unwrap_or_else(|f| panic!("{}", f.message));
        assert_eq!(served.bytes.len(), limit + 1);
        let read = obi::admitted(big.as_slice()).unwrap();
        assert_eq!(&*served.bytes, read.as_slice());
        let report = served.validation.unwrap();
        let report = report.report();
        assert_eq!(report.conclusion, openbindings::Conformance::Undetermined);
        assert!(report.findings.iter().any(|f| f.code == "byte-limit"));
    }

    #[test]
    fn direct_document_http_statuses_keep_gating_distinct_from_not_found() {
        let status = |code, challenge| {
            fetch("https://test/doc", Purpose::Document, |_, _| {
                let mut response = response(code, None, b"");
                if challenge {
                    response
                        .headers
                        .push(Header::new("WWW-Authenticate", br#"Basic realm="test""#));
                }
                answered(response)
            })
            .map(|_| ())
            .map_err(obi::Problem::from)
        };
        // With a challenge or without one.
        for challenge in [false, true] {
            let asks = status(401, challenge).unwrap_err();
            assert_eq!(asks.status.code(), 2);
            assert!(asks.message.contains("asks for sign-in (401)"));
            assert_eq!(asks.unread.unwrap().reason, Unread::SignIn);
            assert!(asks.hints[0].contains("standard input"));
            let denied = status(403, challenge).unwrap_err();
            assert_eq!(denied.status.code(), 2);
            assert!(denied.message.contains("refused access (HTTP 403)"));
            assert_eq!(denied.unread.unwrap().reason, Unread::HttpStatus);
            assert!(denied.hints[0].starts_with("a sign-in may be needed"));
            assert!(denied.hints[0].contains("standard input"));
        }
        let problem = status(404, false).unwrap_err();
        assert_eq!(problem.status.code(), 2);
        assert!(problem.message.contains("does not exist"));
        assert!(status(200, false).is_ok());
    }

    fn description_policy() -> &'static DescriptionPolicy {
        crate::installed_kinds::builtins().description_readers(None)[0].retrieval()
    }

    /// A description is read as the OpenAPI kinds retrieve one (OA31-014,
    /// OA31-015): no Accept, and only a complete final 200 gives it.
    #[test]
    fn a_description_is_read_without_accept_from_a_final_200_only() {
        let read = |status: u16| {
            let mut accepts = vec![];
            let result = runtime().block_on(timed(
                "https://test/openapi.yaml",
                Purpose::Description(description_policy()),
                DEADLINE,
                |_, accept| {
                    accepts.push(accept);
                    answered(response(status, None, b"openapi: 3.1.0"))
                },
            ));
            assert_eq!(accepts, [None]);
            result
        };
        assert_eq!(read(200).unwrap().fetched.bytes, b"openapi: 3.1.0");
        for status in [204, 206] {
            let error = read(status).unwrap_err();
            assert_eq!(
                error.message,
                format!(
                    "https://test/openapi.yaml answered HTTP {status}; ob reads a description only from a complete 200 response"
                )
            );
            assert_eq!(obi::Problem::from(error).status.code(), 2);
        }
        let missing = read(404).unwrap_err();
        assert_eq!(
            missing.message,
            "https://test/openapi.yaml answered HTTP 404"
        );
        assert_eq!(
            read(500).unwrap_err().message,
            "https://test/openapi.yaml answered HTTP 500"
        );
        for (status, words) in [
            (401, "asks for sign-in (401)"),
            (403, "refused access (HTTP 403)"),
        ] {
            let problem = obi::Problem::from(read(status).unwrap_err());
            assert!(problem.message.contains(words), "{}", problem.message);
        }
    }

    #[test]
    fn a_retrieved_description_stores_the_wire_url_after_redirects() {
        for (location, expected) in [
            ("https://api.test:443/spec", "https://api.test/spec"),
            ("http://api.test:80/spec", "http://api.test/spec"),
            ("http://api.test:08123/spec", "http://api.test:8123/spec"),
        ] {
            let fetched = fetch(
                "http://api.test/docs",
                Purpose::Description(description_policy()),
                |url, _| {
                    answered(if url.ends_with("/docs") {
                        response(301, Some(location), b"")
                    } else {
                        assert_eq!(url, expected);
                        response(200, None, b"{}")
                    })
                },
            )
            .unwrap();
            assert_eq!(fetched.uri, expected);
        }
    }

    /// A description is read to one byte past the kinds' document limit,
    /// with the size its response gave, for its reader to refuse.
    #[test]
    fn a_description_is_read_to_one_byte_past_the_kinds_limit() {
        let limit = description_policy().limit;
        let big = vec![b' '; limit + 4096];
        let retrieval = runtime()
            .block_on(timed(
                "https://test/openapi.json",
                Purpose::Description(description_policy()),
                DEADLINE,
                |_, _| {
                    let mut answer = response(200, None, &big);
                    let length = big.len().to_string();
                    answer
                        .headers
                        .push(Header::new("Content-Length", length.as_str()));
                    answered(answer)
                },
            ))
            .unwrap_or_else(|f| panic!("{}", f.message));
        assert_eq!(retrieval.fetched.bytes.len(), limit + 1);
        assert_eq!(retrieval.length, Some(big.len() as u64));
    }

    #[test]
    fn a_document_url_that_answers_404_does_not_exist_and_an_origin_publishes_nothing() {
        let error = fetch("https://test/doc.json", Purpose::Document, |_, _| {
            answered(response(404, None, b""))
        })
        .unwrap_err();
        assert_eq!(error.message, "https://test/doc.json does not exist");
        let error = runtime()
            .block_on(read_document("https://test", DEADLINE, |url, accept| {
                assert_eq!(url, "https://test/.well-known/openbindings");
                assert_eq!(accept, Some(discovery::ACCEPT));
                answered(response(404, None, b""))
            }))
            .err()
            .unwrap();
        assert!(matches!(error.reason, Reason::NotPublished));
        // consumer F9: the message names the path asked and its answer.
        assert_eq!(
            error.message,
            "no OBI is published at https://test: its well-known path https://test/.well-known/openbindings answered 404 Not Found"
        );
        assert_eq!(obi::Problem::from(error).status, Status::No);
        // After a redirect, the message says where the 404 came from.
        let mut n = 0;
        let error = runtime()
            .block_on(read_document("https://test", DEADLINE, |_, _| {
                n += 1;
                answered(if n == 1 {
                    response(301, Some("/moved?ticket=1"), b"")
                } else {
                    response(404, None, b"")
                })
            }))
            .err()
            .unwrap();
        assert_eq!(
            error.message,
            "no OBI is published at https://test: its well-known path https://test/.well-known/openbindings (after a redirect to https://test/moved) answered 404 Not Found"
        );
    }

    /// A request's cause in plain words (STYLE S4), never an OS error's own
    /// text such as "Connection refused (os error 61)" (consumer C1).
    #[test]
    fn a_known_cause_reads_in_plain_words() {
        #[derive(Debug)]
        struct Dns;
        impl std::fmt::Display for Dns {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("dns error")
            }
        }
        impl std::error::Error for Dns {}
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert_eq!(plain_reason(&refused), Some("the connection was refused"));
        assert_eq!(
            plain_reason(&Dns),
            Some("the host name could not be resolved")
        );
        let other = std::io::Error::other("something else");
        assert_eq!(plain_reason(&other), None);
    }

    /// A failed TLS handshake in plain words, never the TLS library's own
    /// text such as "tls handshake eof" (e2e7 cons F10).
    #[test]
    fn a_failed_tls_handshake_reads_in_plain_words() {
        use std::io::{Error, ErrorKind};
        let unsecured = Some("the secure connection could not be set up");
        let closed = Error::new(ErrorKind::UnexpectedEof, "tls handshake eof");
        assert_eq!(plain_reason(&closed), unsecured);
        let alert = rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure);
        assert_eq!(
            plain_reason(&Error::new(ErrorKind::InvalidData, alert)),
            unsecured
        );
        let issuer = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert_eq!(
            plain_reason(&Error::new(ErrorKind::InvalidData, issuer)),
            Some("its certificate could not be verified")
        );
        // An end of input after the handshake is not a failed handshake.
        let late = Error::new(ErrorKind::UnexpectedEof, "peer closed connection");
        assert_eq!(plain_reason(&late), None);
    }

    /// The same, through the client, against a loopback server that speaks
    /// no TLS: one that closes the connection, and one that answers in
    /// plain HTTP.
    #[test]
    #[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
    fn https_to_a_server_without_tls_reads_in_plain_words() {
        use std::io::Write;
        use std::net::{Shutdown, TcpListener};
        for answer in [
            &b""[..],
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("https://{}/doc.json", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut hello = [0; 4096];
                let _ = Read::read(&mut stream, &mut hello);
                stream.write_all(answer).unwrap();
                stream.shutdown(Shutdown::Write).unwrap();
                std::thread::sleep(Duration::from_millis(500));
            });
            let error = runtime()
                .block_on(document(&Client::default(), &url, DEADLINE))
                .err()
                .unwrap();
            assert_eq!(
                error.message,
                format!("cannot read {url}: the secure connection could not be set up")
            );
            server.join().unwrap();
        }
    }

    // One policy for both paths: a refused discovery redirect says why, as
    // a direct read's does.
    #[test]
    fn a_refused_discovery_redirect_says_why() {
        let error = runtime()
            .block_on(read_document("https://test", DEADLINE, |_, _| {
                answered(response(302, Some("http://test/plain"), b""))
            }))
            .err()
            .unwrap();
        assert_eq!(
            error.message,
            "https://test/.well-known/openbindings redirected to http://test/plain; ob does not follow a redirect from https to http"
        );
    }

    // Panel r14 item 31: a document another host or port served is warned
    // of once, naming the URL typed and the one that answered, each without
    // its userinfo, query or fragment.
    #[test]
    fn another_host_or_port_that_served_a_document_is_named() {
        assert_eq!(
            moved(
                "http://a.test/d.json?t=1#x",
                "http://b.test/d.json?sig=2",
                1
            )
            .as_deref(),
            Some("http://a.test/d.json was served by http://b.test/d.json, after a redirect")
        );
        assert_eq!(
            moved("http://a.test:8080/d", "http://a.test:8081/d", 3).as_deref(),
            Some("http://a.test:8080/d was served by http://a.test:8081/d, after 3 redirects")
        );
        // Ports as given: an upgrade between other ports moves the port.
        assert!(moved("http://a.test:8080/d", "https://a.test:8443/d", 1).is_some());
        // The same host and port, a path moved within it, or an upgrade
        // from http to https between the default ports: nothing moved.
        for (asked, served) in [
            ("http://A.test/d", "http://a.test/e"),
            ("http://a.test/d", "https://a.test/d"),
            ("http://a.test:80/d", "https://a.test/d"),
            ("https://a.test/d", "https://a.test:443/e"),
        ] {
            assert_eq!(moved(asked, served, 1), None, "{asked} {served}");
        }
    }

    #[test]
    fn a_read_by_url_and_by_discovery_warn_of_the_host_that_served_it() {
        let doc = br#"{"openbindings":"0.2.0","operations":{}}"#;
        let mut n = 0;
        let served = runtime()
            .block_on(read_document("http://a.test/d.json", DEADLINE, |_, _| {
                n += 1;
                answered(if n == 1 {
                    response(302, Some("http://b.test/d.json?ticket=1"), b"")
                } else {
                    response(200, None, doc)
                })
            }))
            .unwrap_or_else(|f| panic!("{}", f.message));
        assert_eq!(
            served.warnings().collect::<Vec<_>>(),
            ["http://a.test/d.json was served by http://b.test/d.json, after a redirect"]
        );
        let mut n = 0;
        let served = runtime()
            .block_on(read_document("https://a.test", DEADLINE, |_, _| {
                n += 1;
                answered(if n == 1 {
                    response(301, Some("https://b.test/.well-known/openbindings"), b"")
                } else {
                    response(200, None, doc)
                })
            }))
            .unwrap_or_else(|f| panic!("{}", f.message));
        let warnings = served.warnings().collect::<Vec<_>>();
        assert_eq!(
            warnings[0],
            "https://a.test was served by https://b.test/.well-known/openbindings, after a redirect"
        );
        // Served where it was asked for: no warning of where it came from.
        let served = runtime()
            .block_on(read_document("https://a.test/d.json", DEADLINE, |_, _| {
                answered(response(200, None, doc))
            }))
            .unwrap_or_else(|f| panic!("{}", f.message));
        assert_eq!(served.warnings().count(), 0);
    }
}

#[cfg(test)]
#[test]
fn document_client_startup_names_the_input_and_a_local_alternative() {
    let failure = not_started(
        "https://fixture.invalid/document?token=private",
        Purpose::Document,
        std::io::Error::other("worker unavailable"),
    );
    let error: obi::Problem = failure.into();
    assert!(
        error
            .message
            .contains("cannot start the HTTP client for https://fixture.invalid/document")
    );
    assert!(error.message.contains("worker unavailable"));
    assert!(!error.message.contains("private"));
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("local document"))
    );
}

#[cfg(test)]
#[test]
fn redirects_explain_unresolvable_and_downgraded_targets() {
    for (base, target, cause) in [
        ("invalid", "/path", "redirect ob cannot resolve"),
        (
            "https://service.test/doc",
            "http://service.test/next",
            "does not follow a redirect from https to http",
        ),
    ] {
        let error: obi::Problem = follow(
            &Hops::new(base),
            Purpose::Document,
            base,
            &[Header::new("Location", target.as_bytes())],
        )
        .unwrap_err()
        .into();
        assert!(
            error.message.contains(base) && error.message.contains(cause),
            "{:?}",
            error.message
        );
        assert!(
            error
                .hints
                .iter()
                .any(|hint| hint.contains("final URL or a local document file"))
        );
    }
}

#[cfg(test)]
#[test]
fn transport_failures_preserve_the_reason_and_offer_a_readable_document() {
    let url = reqwest::Url::parse("https://example.test/schemas/task").unwrap();
    let status = reqwest::Response::from(http::Response::builder().status(500).body("").unwrap())
        .error_for_status()
        .unwrap_err();
    let unknown = transport(status);
    assert_eq!(
        unknown.message,
        "the HTTP client returned no transport reason"
    );
    let certificate = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
    let reason = plain_reason(&certificate).unwrap();
    assert_eq!(reason, "its certificate could not be verified");
    for reason in [unknown, RequestError::new(ErrorKind::Network, reason)] {
        let problem = obi::Problem::from(unreadable(
            url.as_str(),
            Purpose::Document,
            DEADLINE,
            &reason,
        ));
        assert!(
            problem.message.contains(url.as_str()) && problem.message.contains(&reason.message)
        );
        assert!(
            problem
                .hints
                .iter()
                .any(|h| h.contains("give ob a readable local document"))
        );
    }
}
