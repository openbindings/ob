use super::*;
use http::{DiscoveryOutcome, HttpResponse, RequestError, ResponseBody};
use openbindings::{
    DocumentValidation, JsonLimits, VersionDecision, VersionRefusal, check_version,
    validate_document,
};
use openbindings_http_discovery as http;
use reqwest::Url;
use std::{future::Future, sync::Arc, time::Duration};

pub(super) fn is_url(name: &str) -> bool {
    name.split_once("://")
        .is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
}

// Keep the resource spelling until discovery has been distinguished from a
// direct URL. A direct /a/.. request normalizes to / on the wire.
fn authority_and_resource(name: &str) -> (&str, &str) {
    let rest = name.split_once("://").map_or("", |(_, rest)| rest);
    rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()))
}

/// A bare origin, looked up at /.well-known/openbindings (R1).
fn is_origin(name: &str) -> bool {
    matches!(authority_and_resource(name).1, "" | "/")
}

/// One spelling for each document a URL reads: an origin as its serialization
/// (lowercase scheme and host, no default port, no trailing slash), and any
/// other URL as it is requested, without the fragment no request carries.
pub(super) fn document_key(name: &str) -> Result<String> {
    let mut url = parse_url(name)?;
    if is_origin(name) {
        return Ok(url.origin().ascii_serialization());
    }
    url.set_fragment(None);
    Ok(url.into())
}

struct Body {
    response: reqwest::Response,
    chunk: std::io::Cursor<Vec<u8>>,
}
impl ResponseBody for Body {
    async fn read(&mut self, buf: &mut [u8]) -> std::result::Result<usize, RequestError> {
        use std::io::Read;
        loop {
            let count = self.chunk.read(buf).map_err(|_| {
                RequestError::new(http::ErrorKind::Other, "HTTP body buffer failed")
            })?;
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
fn transport(error: reqwest::Error) -> RequestError {
    if error.is_timeout() {
        RequestError::new(http::ErrorKind::Timeout, "the server stopped answering")
    } else {
        RequestError::new(http::ErrorKind::Network, "HTTP request failed")
    }
}
/// A read that failed. A server that stops answering is named as such.
fn unreadable(url: &str, error: &RequestError) -> Error {
    if error.kind == http::ErrorKind::Timeout {
        return silent(url);
    }
    Error::usage(format!("cannot read {url}: {error}"))
}
fn silent(url: &str) -> Error {
    Error::usage(format!(
        "{url} did not answer within {} seconds",
        IDLE_TIMEOUT.as_secs()
    ))
}
async fn request(
    client: &reqwest::Client,
    url: String,
) -> std::result::Result<HttpResponse<Body>, RequestError> {
    let response = client
        .get(&url)
        .header(reqwest::header::ACCEPT, http::ACCEPT)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(transport)?;
    if response.status().is_success()
        && response
            .headers()
            .get_all(reqwest::header::CONTENT_ENCODING)
            .iter()
            .any(|value| {
                value.to_str().map_or(true, |codings| {
                    codings.split(',').map(str::trim).any(|coding| {
                        !coding.is_empty() && !coding.eq_ignore_ascii_case("identity")
                    })
                })
            })
    {
        return Err(RequestError::new(
            http::ErrorKind::Decode,
            "unsupported HTTP content encoding",
        ));
    }
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| http::Header::new(k.as_str(), v.as_bytes()))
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
struct Clock(std::time::Instant);
impl http::DiscoveryTimer for Clock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    async fn sleep_until(&self, deadline: Duration) {
        tokio::time::sleep(deadline.saturating_sub(self.0.elapsed())).await;
    }
}

struct Download {
    bytes: Arc<[u8]>,
    validation: std::result::Result<DocumentValidation, VersionRefusal>,
    endpoint: Option<String>,
}
pub(super) fn parse_url(s: &str) -> Result<Url> {
    let bad = || Error::usage("expected an absolute http:// or https:// URL without credentials");
    let url = Url::parse(s).map_err(|_| bad())?;
    let (authority, _) = authority_and_resource(s);
    if !is_url(s)
        || authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || s.contains('\\')
        || s.bytes().any(|b| b <= 32 || b == 127)
    {
        return Err(bad());
    }
    Ok(url)
}

async fn download<
    B: ResponseBody,
    F: Future<Output = std::result::Result<HttpResponse<B>, RequestError>>,
>(
    name: &str,
    out: Option<&str>,
    timeout: Option<Duration>,
    mut get: impl FnMut(String) -> F,
) -> Result<Download> {
    let url = parse_url(name)?;
    if timeout == Some(Duration::ZERO) {
        return Err(timed_out());
    }
    let started = std::time::Instant::now();
    let options = http::ClientOptions {
        allow_http: true,
        max_document_bytes: JsonLimits::default().max_bytes,
        timeout,
    };
    if !is_origin(name) {
        return direct(url, out, get).await;
    }
    let endpoint = options
        .endpoint(name)
        .map_err(|_| Error::usage("invalid HTTP discovery origin"))?;
    let (mut requests, mut last) = (0usize, endpoint.clone());
    let result = http::discover(
        name,
        &options,
        &http::CancellationToken::new(),
        &Clock(std::time::Instant::now()),
        |r| {
            requests += 1;
            last.clone_from(&r.url);
            get(r.url)
        },
    )
    .await
    .map_err(|_| Error::usage("cannot start HTTP discovery"))?;
    let hops = Hops {
        asked: &endpoint,
        last: result
            .metadata
            .as_ref()
            .and_then(|m| m.final_url.clone())
            .unwrap_or(last),
        redirects: requests.saturating_sub(1),
    };
    let validation = match result.outcome {
        DiscoveryOutcome::Found { document } => document.document().validate(),
        DiscoveryOutcome::VersionRefused { refusal } => Err(refusal),
        DiscoveryOutcome::NonConformant { validation }
        | DiscoveryOutcome::Undetermined { validation } => Ok(validation),
        DiscoveryOutcome::Absent => {
            return Err(Error::new(1, "", format!("no OBI is published at {name}")));
        }
        DiscoveryOutcome::Gated | DiscoveryOutcome::HttpStatus => {
            let status = result.metadata.as_ref().map_or(0, |m| m.status);
            return Err(http_error(&hops, status, out));
        }
        DiscoveryOutcome::BodyLimit { .. } => return Err(too_large()),
        // The deadline, or a connection that stopped answering.
        DiscoveryOutcome::Timeout => {
            return Err(match timeout {
                Some(limit) if started.elapsed() >= limit => timed_out(),
                _ => silent(&hops.place()),
            });
        }
        DiscoveryOutcome::TransportError { error } | DiscoveryOutcome::BodyError { error } => {
            return Err(unreadable(&hops.place(), &error));
        }
        _ => return Err(Error::usage(format!("cannot read {}", hops.place()))),
    };
    Ok(Download {
        bytes: result
            .body
            .ok_or_else(|| Error::usage("missing response body"))?,
        validation,
        endpoint: Some(endpoint),
    })
}
async fn direct<
    B: ResponseBody,
    F: Future<Output = std::result::Result<HttpResponse<B>, RequestError>>,
>(
    mut url: Url,
    out: Option<&str>,
    mut get: impl FnMut(String) -> F,
) -> Result<Download> {
    let asked = url.to_string();
    let mut hops = Hops {
        asked: &asked,
        last: asked.clone(),
        redirects: 0,
    };
    loop {
        // A fragment never travels in a request.
        url.set_fragment(None);
        let mut response = get(url.to_string())
            .await
            .map_err(|e| unreadable(&hops.place(), &e))?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            let next = response
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case("location"))
                .and_then(|h| std::str::from_utf8(&h.value).ok())
                .and_then(|s| url.join(s).ok())
                .ok_or_else(|| {
                    Error::usage(format!(
                        "{} answered with an invalid redirect",
                        hops.place()
                    ))
                })?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Err(Error::usage(format!(
                    "{} redirects from https to http, which ob does not follow",
                    hops.place()
                )));
            }
            if hops.redirects == http::MAX_REDIRECTS {
                return Err(Error::usage(format!(
                    "{} redirects again; ob follows at most {} redirects",
                    hops.place(),
                    http::MAX_REDIRECTS
                )));
            }
            url = parse_url(next.as_str()).map_err(|_| {
                Error::usage(format!(
                    "{} redirects to a URL ob does not follow: one that is not http or https, or that carries credentials",
                    hops.place()
                ))
            })?;
            hops.redirects += 1;
            hops.last = url.to_string();
            continue;
        }
        if !(200..300).contains(&response.status) {
            return Err(http_error(&hops, response.status, out));
        }
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let n = response
                .body
                .read(&mut buf)
                .await
                .map_err(|e| unreadable(&hops.place(), &e))?;
            if n == 0 {
                break;
            }
            if n > buf.len() || bytes.len() + n > JsonLimits::default().max_bytes {
                return Err(too_large());
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        let validation = validate_document(&bytes);
        return Ok(Download {
            bytes: bytes.into(),
            validation,
            endpoint: None,
        });
    }
}
/// The URL ob asked for and, after redirects, the URL that answered. Either
/// can carry a credential in its query, such as a ticket or a presigned
/// signature a server chose for its redirect target, so both are shown
/// without their query or fragment.
struct Hops<'a> {
    asked: &'a str,
    last: String,
    redirects: usize,
}
impl Hops<'_> {
    fn place(&self) -> String {
        let asked = text::public_url(self.asked);
        let last = text::public_url(&self.last);
        match self.redirects {
            0 => asked.into_owned(),
            1 => format!("{asked} (after a redirect to {last})"),
            n => format!("{asked} (after {n} redirects, at {last})"),
        }
    }
}
fn too_large() -> Error {
    Error::usage("response exceeds the document size limit")
}
fn http_error(hops: &Hops<'_>, status: u16, out: Option<&str>) -> Error {
    let place = hops.place();
    if matches!(status, 401 | 403) {
        // A retry command would have to repeat the query or fragment that
        // place leaves out, so a URL that has one gets no command.
        if hops.asked.contains(['?', '#']) {
            return obi::gated(&place, status).into();
        }
        let file = out.map(text::shell).unwrap_or("<file>".into());
        let follow = if hops.redirects > 0 { "L" } else { "" };
        let hint = format!(
            "fetch it with a tool that can sign in and keep the result, then give ob the file:\n    curl -sf{follow} -H \"Authorization: Bearer $TOKEN\" {} > {file}",
            text::shell(&text::public_url(hops.asked))
        );
        return obi::gated_with_hint(&place, status, hint).into();
    }
    Error::usage(format!("{place} answered HTTP {status}"))
}
/// How long ob waits to connect, and then for each read, before it gives up
/// on a server that stopped answering. A call's deadline can end it sooner.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// A client that follows no redirect itself, sends no referrer, and stops
/// waiting on a stalled connection.
pub(super) fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(IDLE_TIMEOUT)
        .build()
}
async fn retrieve(name: &str, out: Option<&str>, timeout: Option<Duration>) -> Result<Download> {
    #[cfg(test)]
    if std::env::var_os("OB_SERVICE_FIXTURE_HTTP").is_some() {
        return download(name, out, timeout, fixture::request).await;
    }
    let client = client().map_err(|_| Error::usage("cannot start HTTP client"))?;
    download(name, out, timeout, |url| request(&client, url)).await
}
fn native(name: &str, out: Option<&str>) -> Result<Download> {
    runtime()?.block_on(retrieve(name, out, None))
}
/// Read a document by URL within what remains of a deadline, if one is set.
pub(super) async fn load(name: &str, timeout: Option<Duration>) -> Result<Loaded> {
    let d = retrieve(name, None, timeout).await?;
    let validation = d.validation.map_err(|r| unsupported(name, r.declared()))?;
    Ok(Loaded {
        name: text::public_url(name).into_owned(),
        text: d.bytes,
        validation,
    })
}
/// The deadline passed while the document was being read.
pub(super) fn timed_out() -> Error {
    Error::new(1, "ERR_CANCELLED", "the deadline for the call passed")
}

pub(super) fn unsupported(name: &str, version: &str) -> Error {
    Error::new(
        3,
        "ERR_UNSUPPORTED_VERSION",
        format!(
            "{} declares OpenBindings {}, outside the 0.2 line this ob reads",
            if is_url(name) {
                text::public_url(name)
            } else {
                text::visible(obi::name(name))
            },
            text::visible(version)
        ),
    )
}
pub(super) fn run(m: &ArgMatches) -> Result<u8> {
    let name = arg(m, "url");
    let out = m.get_one::<String>("out").map(String::as_str);
    let force = m.get_flag("force");
    parse_url(name)?;
    if let Some(path) = out
        && !force
        && std::fs::symlink_metadata(path).is_ok()
    {
        return Err(exists(path));
    }
    save(native(name, out)?, name, out, force)
}
fn exists(path: &str) -> Error {
    Error::new(
        3,
        "",
        format!(
            "{} already exists; give --force to replace it",
            text::visible(path)
        ),
    )
}
fn summary(d: &Download, name: &str, out: Option<&str>) -> Result<Option<String>> {
    let unsupported = |version: &str| -> Result<Option<String>> {
        writeln!(
            io::stderr(),
            "warning: {name} declares OpenBindings {}; this ob reads 0.2",
            text::visible(version)
        )?;
        Ok(None)
    };
    let v = match &d.validation {
        Ok(v) => v,
        Err(r) => return unsupported(r.declared()),
    };
    let missing = || Error::usage(format!("{name} declares no OpenBindings version"));
    let version = declaration::from_document(v, &d.bytes).ok_or_else(missing)?;
    match check_version(&version) {
        VersionDecision::Supported => (),
        VersionDecision::Unsupported => return unsupported(&version),
        VersionDecision::Malformed => return Err(missing()),
    }
    if v.report().conclusion != Conformance::Conformant {
        let state = if v.report().conclusion == Conformance::NonConformant {
            "document is non-conformant"
        } else {
            "document conformance is undetermined"
        };
        writeln!(
            io::stderr(),
            "warning: {state} ({}); ob validate {} lists the findings",
            rules(v),
            text::shell(out.unwrap_or(name))
        )?;
    }
    Ok(v.conformant()
        .map(|doc| {
            [doc.name(), doc.version()]
                .into_iter()
                .flatten()
                .map(text::visible)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|label| !label.is_empty()))
}
fn save(d: Download, name: &str, out: Option<&str>, force: bool) -> Result<u8> {
    let mut labels: Vec<_> = summary(&d, &text::public_url(name), out)?
        .into_iter()
        .collect();
    if let Some(path) = out {
        crate::storage::create(path, &d.bytes, force).map_err(|e| match e {
            crate::error::Error::Command(Status::Refused, _) if !force => exists(path),
            other => Error::from(other),
        })?;
        if let Some(endpoint) = d.endpoint {
            labels.push(format!("from {endpoint}"));
        }
        let suffix = if labels.is_empty() {
            String::new()
        } else {
            format!(" ({})", labels.join(", "))
        };
        crate::output::summary(
            &mut io::stderr().lock(),
            format_args!("wrote {}{suffix}", text::visible(path)),
        )?;
    } else {
        io::stdout()
            .lock()
            .write_all(&d.bytes)
            .map_err(Error::output)?;
    }
    Ok(0)
}

#[cfg(test)]
#[path = "../../tests/support/service_transport.rs"]
mod fixture;
