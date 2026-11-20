use crate::{
    error::{Error, Result},
    obi, text,
};
use fluent_uri::{Uri, UriRef};
use http_body_util::{BodyExt, Empty};
use hyper::{
    Response, StatusCode,
    body::{Body, Bytes},
    header::LOCATION,
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use openbindings::JsonLimits;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long one retrieval of a document or schema may take: connecting, every
/// redirect and reading the body share it, as the SDK's discovery deadline
/// bounds a whole attempt. A stalled server and a slow trickle both fail the
/// read (exit 2) instead of holding the command forever.
pub(crate) const DEADLINE: Duration = Duration::from_secs(30);

const FETCHABLE: &str = "ob fetches only http and https URLs without credentials";

pub(crate) fn checked_url(uri: &str) -> Result<Uri<&str>> {
    fetchable(uri).ok_or_else(|| {
        Error::usage(format!(
            "cannot fetch {}: {FETCHABLE}",
            without_credentials(uri)
        ))
    })
}

fn fetchable(uri: &str) -> Option<Uri<&str>> {
    Uri::parse(uri).ok().filter(|url| {
        let scheme = url.scheme().as_str();
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && url
                .authority()
                .is_some_and(|a| a.userinfo().is_none() && !a.host().is_empty())
    })
}

/// A URI ob refuses to fetch, for a message: its userinfo, query and
/// fragment left out, since any of them can hold a secret.
fn without_credentials(uri: &str) -> String {
    let shown = uri
        .split_once("://")
        .and_then(|(scheme, rest)| {
            let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
            let at = authority.rfind('@')?;
            Some(format!("{scheme}://{}", &rest[at + 1..]))
        })
        .unwrap_or_else(|| uri.to_owned());
    text::public_url(&shown).into_owned()
}

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Document,
    Schema,
}

type HttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

/// A retrieved resource and the URI that served it, after any redirects: the
/// base for the body's relative references (RFC 3986 §5.1.3).
#[derive(Debug)]
pub(crate) struct Fetched {
    pub(crate) uri: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Http(Option<(Runtime, HttpClient)>);

impl Http {
    pub fn get(&mut self, uri: &str, purpose: Purpose) -> Result<Vec<u8>> {
        self.fetch(uri, purpose).map(|fetched| fetched.bytes)
    }

    pub fn fetch(&mut self, uri: &str, purpose: Purpose) -> Result<Fetched> {
        let url = checked_url(uri)?;
        if self.0.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let connector = HttpsConnectorBuilder::new()
                .try_with_platform_verifier()
                .map_err(|_| Error::usage("cannot initialize the platform TLS verifier"))?
                .https_or_http()
                .enable_http1()
                .build();
            let client = Client::builder(TokioExecutor::new()).build(connector);
            self.0 = Some((runtime, client));
        }
        let (runtime, client) = self.0.as_ref().expect("initialized HTTP client");
        let retrieval = fetch(url, purpose, async |target| {
            client
                .get(target)
                .await
                .map_err(|e| Error::usage(format!("cannot fetch {}: {e}", text::public_url(uri))))
        });
        runtime.block_on(within(DEADLINE, uri, retrieval))
    }
}

async fn within<T>(
    deadline: Duration,
    uri: &str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(deadline, work)
        .await
        .unwrap_or_else(|_| Err(Error::usage(format!("{} timed out", text::public_url(uri)))))
}

/// Send the RFC 3986 request target. A WHATWG URL parser would turn an
/// authored path like /%2E%2E/schema into /schema before dispatch.
async fn fetch<B>(
    url: Uri<&str>,
    purpose: Purpose,
    mut get: impl AsyncFnMut(hyper::Uri) -> Result<Response<B>>,
) -> Result<Fetched>
where
    B: Body<Data = Bytes> + Unpin,
{
    let mut url = url.strip_fragment().to_owned();
    let requested = text::public_url(url.as_str()).into_owned();
    for _ in 0..=10 {
        let target = url.as_str().parse().map_err(|_| {
            Error::usage(format!(
                "cannot fetch {}: its URI cannot be sent in an HTTP request",
                text::public_url(url.as_str())
            ))
        })?;
        let res = get(target).await?;
        if matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let next = res
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| UriRef::parse(s).ok())
                .ok_or_else(|| {
                    Error::usage(format!(
                        "{} returned an invalid redirect",
                        text::public_url(url.as_str())
                    ))
                })?;
            url = redirect(&url, next)?;
            continue;
        }
        let bytes = body(res, url.as_str(), purpose).await?;
        return Ok(Fetched {
            uri: url.into_string(),
            bytes,
        });
    }
    Err(Error::usage(format!(
        "{requested} redirected more than 10 times"
    )))
}

fn redirect(base: &Uri<String>, location: UriRef<&str>) -> Result<Uri<String>> {
    let reference = location.strip_fragment();
    let shown = text::public_url(base.as_str());
    let absolute = crate::schema::resource::resolve(base.as_str(), reference.as_str())
        .ok_or_else(|| Error::usage(format!("{shown} returned a redirect ob cannot resolve")))?;
    // The target is the server's; it may carry a secret, so it is not shown.
    let target = fetchable(&absolute).ok_or_else(|| {
        Error::usage(format!(
            "{shown} redirected to a URL ob does not fetch; {FETCHABLE}"
        ))
    })?;
    if base.scheme().as_str().eq_ignore_ascii_case("https")
        && !target.scheme().as_str().eq_ignore_ascii_case("https")
    {
        return Err(Error::usage(format!(
            "{shown} redirected to {}; ob does not follow a redirect from https to http",
            text::public_url(target.as_str())
        )));
    }
    Ok(target.to_owned())
}

pub(crate) fn check_status(shown: &str, status: StatusCode, purpose: Purpose) -> Result<()> {
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        if matches!(purpose, Purpose::Document) {
            return Err(obi::gated(shown, status.as_u16()).into());
        }
        return Err(Error::usage(format!(
            "{shown} asks for sign-in ({}), which ob does not supply\nhint: fetch the schema with a tool that can sign in and embed it under schemas with its URI as its $id",
            status.as_u16()
        )));
    }
    if matches!(purpose, Purpose::Document) && status == StatusCode::NOT_FOUND {
        return Err(Error::usage(format!("{shown} does not exist")));
    }
    if !status.is_success() {
        return Err(Error::usage(format!(
            "{shown} answered HTTP {}",
            status.as_u16()
        )));
    }
    Ok(())
}

async fn body<B: Body<Data = Bytes> + Unpin>(
    mut res: Response<B>,
    uri: &str,
    purpose: Purpose,
) -> Result<Vec<u8>> {
    let shown = text::public_url(uri);
    let status = res.status();
    check_status(&shown, status, purpose)?;
    let limit = JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    while let Some(frame) = res.body_mut().frame().await {
        let frame =
            frame.map_err(|_| Error::usage(format!("cannot read the response from {shown}")))?;
        if let Some(chunk) = frame.data_ref() {
            if chunk.len() > limit - bytes.len() {
                return Err(Error::usage(format!(
                    "{shown} served more than {limit} bytes, the most ob reads from a URL"
                )));
            }
            bytes.extend_from_slice(chunk);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::Full;

    fn runtime() -> Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn get_uses_the_exact_sdk_path_and_query_and_follows_redirects_without_credentials() {
        let source = checked_url("https://E.test/a/%2E%2E/date.json?x=%2f#date").unwrap();
        let mut paths = vec![];
        let result = runtime()
            .block_on(fetch(source, Purpose::Schema, async |target| {
                paths.push(target.path_and_query().unwrap().as_str().to_string());
                Ok(match paths.len() {
                    1 => Response::builder()
                        .status(307)
                        .header(LOCATION, "https://other.test/assets/%2E%2E?z=1")
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    2 => Response::builder()
                        .status(302)
                        .header(LOCATION, "current.json")
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    _ => Response::new(Full::new(Bytes::from_static(b"false"))),
                })
            }))
            .unwrap();
        assert_eq!(
            paths,
            [
                "/a/%2E%2E/date.json?x=%2f",
                "/assets/%2E%2E?z=1",
                "/assets/current.json"
            ]
        );
        assert_eq!(result.bytes, b"false");
        // The URI that served the body is its base (RFC 3986 §5.1.3).
        assert_eq!(result.uri, "https://other.test/assets/current.json");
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
            let source = checked_url("http://test/r").unwrap();
            let error = runtime()
                .block_on(fetch(source, Purpose::Schema, async |_| {
                    n += 1;
                    let mut response = Response::builder().status(status);
                    if let Some(value) = redirect {
                        response = response.header(LOCATION, value);
                    }
                    Ok(response
                        .body(Full::new(Bytes::from_static(b"secret")))
                        .unwrap())
                }))
                .unwrap_err();
            let Error::Command(status_code, message) = error else {
                panic!("expected a fetch error")
            };
            assert_eq!(status_code.code(), 2);
            assert_eq!(n, 1);
            assert!(!message.contains("secret"));
            if status == 401 || status == 403 {
                assert!(message.contains(&status.to_string()) && message.contains("\nhint: "));
            }
        }
    }
    /// A body that never ends.
    struct Stalled;

    impl Body for Stalled {
        type Data = Bytes;
        type Error = std::convert::Infallible;
        fn poll_frame(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, Self::Error>>>
        {
            std::task::Poll::Pending
        }
    }

    // Review (rv-schema) M3: a schema referenced over https is never read
    // over plain http, as the SDK's discovery always refuses that hop.
    #[test]
    fn review_an_https_to_http_redirect_is_refused_before_the_second_request() {
        let mut n = 0;
        let source = checked_url("https://test/schema.json").unwrap();
        let result = runtime().block_on(fetch(source, Purpose::Schema, async |_| {
            n += 1;
            Ok(Response::builder()
                .status(302)
                .header(LOCATION, "http://test/plain.json?private=1")
                .body(Full::new(Bytes::from_static(b"{}")))
                .unwrap())
        }));
        assert_eq!(n, 1, "the plain-HTTP hop was requested");
        let Err(Error::Command(status, message)) = result else {
            panic!("the downgraded body was accepted")
        };
        assert_eq!(status.code(), 2);
        assert_eq!(
            message,
            "https://test/schema.json redirected to http://test/plain.json; ob does not follow a redirect from https to http"
        );
    }

    // Review (rv-schema) m1: a failed acquisition names the URI it was for;
    // a bundle can fetch many.
    #[test]
    fn review_too_many_redirects_names_the_requested_uri() {
        let source = checked_url("http://test/loop.json").unwrap();
        let error = runtime()
            .block_on(fetch(source, Purpose::Schema, async |_| {
                Ok(Response::builder()
                    .status(302)
                    .header(LOCATION, "/loop.json")
                    .body(Full::new(Bytes::new()))
                    .unwrap())
            }))
            .unwrap_err();
        let Error::Command(_, message) = error else {
            panic!("expected a fetch error")
        };
        assert_eq!(
            message,
            "http://test/loop.json redirected more than 10 times"
        );
    }

    // Review (rv-schema) M2: the deadline covers the body read too.
    #[test]
    fn a_response_whose_body_never_ends_times_out_naming_the_uri() {
        let uri = "http://test/slow.json?private=1";
        let source = checked_url(uri).unwrap();
        let retrieval = fetch(source, Purpose::Schema, async |_| {
            Ok(Response::new(Stalled))
        });
        let error = runtime()
            .block_on(within(Duration::from_millis(20), uri, retrieval))
            .unwrap_err();
        let Error::Command(status, message) = error else {
            panic!("expected a fetch error")
        };
        assert_eq!(status.code(), 2);
        assert_eq!(message, "http://test/slow.json timed out");
    }

    #[test]
    fn a_body_past_the_sdk_default_size_stops_before_json_admission() {
        let bytes = Bytes::from(vec![b' '; JsonLimits::default().max_bytes + 1]);
        let response = Response::new(Full::new(bytes));
        let error = runtime()
            .block_on(body(response, "https://test/schema", Purpose::Schema))
            .unwrap_err();
        let Error::Command(status_code, message) = error else {
            panic!("expected a fetch error")
        };
        assert_eq!(status_code.code(), 2);
        assert!(message.contains("https://test/schema served more than"));
    }
}
