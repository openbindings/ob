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

struct Body {
    response: reqwest::Response,
    chunk: std::io::Cursor<Vec<u8>>,
}
impl ResponseBody for Body {
    async fn read(&mut self, buf: &mut [u8]) -> std::result::Result<usize, RequestError> {
        use std::io::Read;
        loop {
            let count = self.chunk.read(buf).map_err(|_| network())?;
            if count > 0 {
                return Ok(count);
            }
            let Some(chunk) = self.response.chunk().await.map_err(|_| network())? else {
                return Ok(0);
            };
            self.chunk = std::io::Cursor::new(chunk.to_vec());
        }
    }
}
fn network() -> RequestError {
    RequestError::new(http::ErrorKind::Network, "HTTP request failed")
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
        .map_err(|_| network())?;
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
    mut get: impl FnMut(String) -> F,
) -> Result<Download> {
    let url = parse_url(name)?;
    let options = http::ClientOptions {
        allow_http: true,
        max_document_bytes: JsonLimits::default().max_bytes,
        ..Default::default()
    };
    if !matches!(authority_and_resource(name).1, "" | "/") {
        return direct(url, out, get).await;
    }
    let endpoint = options
        .endpoint(name)
        .map_err(|_| Error::usage("invalid HTTP discovery origin"))?;
    let result = http::discover(
        name,
        &options,
        &http::CancellationToken::new(),
        &Clock(std::time::Instant::now()),
        |r| get(r.url),
    )
    .await
    .map_err(|_| Error::usage("cannot start HTTP discovery"))?;
    let validation = match result.outcome {
        DiscoveryOutcome::Found { document } => document.document().validate(),
        DiscoveryOutcome::VersionRefused { refusal } => Err(refusal),
        DiscoveryOutcome::NonConformant { validation }
        | DiscoveryOutcome::Undetermined { validation } => Ok(validation),
        DiscoveryOutcome::Absent => {
            return Err(Error::new(1, "", format!("no OBI is published at {name}")));
        }
        DiscoveryOutcome::Gated | DiscoveryOutcome::HttpStatus => {
            let meta = result.metadata.as_ref();
            let url = meta
                .and_then(|m| m.final_url.as_deref())
                .unwrap_or(&endpoint);
            return Err(http_error(url, meta.map_or(0, |m| m.status), out));
        }
        DiscoveryOutcome::BodyLimit { .. } => return Err(too_large()),
        DiscoveryOutcome::TransportError { error } | DiscoveryOutcome::BodyError { error } => {
            return Err(Error::usage(format!("cannot read {endpoint}: {error}")));
        }
        _ => return Err(Error::usage(format!("cannot read {endpoint}"))),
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
    for _ in 0..=http::MAX_REDIRECTS {
        let mut response = get(url.to_string()).await.map_err(|e| {
            Error::usage(format!(
                "cannot read {}: {e}",
                text::public_url(url.as_str())
            ))
        })?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            let next = response
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case("location"))
                .and_then(|h| std::str::from_utf8(&h.value).ok())
                .and_then(|s| url.join(s).ok())
                .ok_or_else(|| Error::usage("invalid HTTP redirect"))?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Err(Error::usage("refused an insecure HTTP redirect"));
            }
            url = parse_url(next.as_str())?;
            continue;
        }
        if !(200..300).contains(&response.status) {
            return Err(http_error(url.as_str(), response.status, out));
        }
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let n = response
                .body
                .read(&mut buf)
                .await
                .map_err(|e| Error::usage(format!("cannot read HTTP response body: {e}")))?;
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
    Err(Error::usage("too many HTTP redirects"))
}
fn too_large() -> Error {
    Error::usage("response exceeds the document size limit")
}
fn http_error(url: &str, status: u16, out: Option<&str>) -> Error {
    let shown = text::public_url(url);
    if matches!(status, 401 | 403) {
        if url.contains(['?', '#']) {
            return obi::gated(&shown, status).into();
        }
        let file = out.map(text::shell).unwrap_or("<file>".into());
        let hint = format!(
            "fetch it with a tool that can sign in and keep the result, then give ob the file:\n    curl -sf -H \"Authorization: Bearer $TOKEN\" {} > {file}",
            text::shell(&shown)
        );
        return obi::gated_with_hint(&shown, status, hint).into();
    }
    Error::usage(format!("{shown} answered HTTP {status}"))
}
fn native(name: &str, out: Option<&str>) -> Result<Download> {
    #[cfg(test)]
    if std::env::var_os("OB_SERVICE_FIXTURE_HTTP").is_some() {
        return runtime()?.block_on(download(name, out, fixture::request));
    }
    runtime()?.block_on(async {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .build()
            .map_err(|_| Error::usage("cannot start HTTP client"))?;
        download(name, out, |url| request(&client, url)).await
    })
}
pub(super) fn load(name: &str) -> Result<Loaded> {
    let d = native(name, None)?;
    let validation = d.validation.map_err(|r| unsupported(name, r.declared()))?;
    Ok(Loaded {
        name: text::public_url(name).into_owned(),
        text: d.bytes,
        validation,
    })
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
