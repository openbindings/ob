use super::{Error, Result};
use crate::{
    obi::{Loaded, Reader},
    text,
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
use tokio::runtime::Runtime;

pub(super) fn load(path: &str, display: bool) -> Result<Loaded> {
    let is_http = path.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if !is_http {
        return Reader::default().read(path).map_err(Into::into);
    }
    if !display {
        return Err(Error::trouble(
            "a schema edit takes a file path or - for standard input, not a URL",
        ));
    }
    let url = checked_url(path)?;
    if matches!(url.path().as_str(), "/" | "") && url.query().is_none() && url.fragment().is_none()
    {
        return Reader::default().read(path).map_err(Into::into);
    }
    Loaded::from_bytes(path, Http::default().get(path, Purpose::Document)?).map_err(Into::into)
}

fn checked_url(uri: &str) -> Result<Uri<&str>> {
    Uri::parse(uri)
        .ok()
        .filter(|url| {
            let scheme = url.scheme().as_str();
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                && url
                    .authority()
                    .is_some_and(|a| a.userinfo().is_none() && !a.host().is_empty())
        })
        .ok_or_else(|| Error::trouble("ob can fetch only http and https URLs without credentials"))
}

#[derive(Clone, Copy)]
pub(super) enum Purpose {
    Document,
    Schema,
}

impl Purpose {
    fn sign_in_hint(self) -> &'static str {
        match self {
            Self::Document => {
                "fetch it with a tool that can sign in and give ob the result as a file or on standard input"
            }
            Self::Schema => {
                "fetch the schema with a tool that can sign in and embed it under schemas with its URI as its $id"
            }
        }
    }
}

type HttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

#[derive(Default)]
pub(super) struct Http(Option<(Runtime, HttpClient)>);

impl Http {
    pub fn get(&mut self, uri: &str, purpose: Purpose) -> Result<Vec<u8>> {
        let url = checked_url(uri)?;
        if self.0.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let connector = HttpsConnectorBuilder::new()
                .try_with_platform_verifier()
                .map_err(|_| Error::trouble("cannot initialize the platform TLS verifier"))?
                .https_or_http()
                .enable_http1()
                .build();
            let client = Client::builder(TokioExecutor::new()).build(connector);
            self.0 = Some((runtime, client));
        }
        let (runtime, client) = self.0.as_ref().expect("initialized HTTP client");
        runtime.block_on(fetch(url, purpose, async |target| {
            client
                .get(target)
                .await
                .map_err(|e| Error::trouble(format!("cannot fetch {}: {e}", text::visible(uri))))
        }))
    }
}

/// Send the RFC 3986 request target. A WHATWG URL parser would turn an
/// authored path like /%2E%2E/schema into /schema before dispatch.
async fn fetch<B>(
    url: Uri<&str>,
    purpose: Purpose,
    mut get: impl AsyncFnMut(hyper::Uri) -> Result<Response<B>>,
) -> Result<Vec<u8>>
where
    B: Body<Data = Bytes> + Unpin,
{
    let mut url = url.strip_fragment().to_owned();
    for _ in 0..=10 {
        let target = url
            .as_str()
            .parse()
            .map_err(|_| Error::trouble("cannot represent the resource URI in an HTTP request"))?;
        let res = get(target).await?;
        if matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let next = res
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| UriRef::parse(s).ok())
                .ok_or_else(|| {
                    Error::trouble(format!(
                        "{} returned an invalid redirect",
                        text::visible(url.as_str())
                    ))
                })?;
            url = redirect(&url, next)?;
            continue;
        }
        return body(res, url.as_str(), purpose).await;
    }
    Err(Error::trouble("too many HTTP redirects"))
}

fn redirect(base: &Uri<String>, location: UriRef<&str>) -> Result<Uri<String>> {
    let reference = location.strip_fragment();
    let absolute = super::resource::resolve(base.as_str(), reference.as_str())
        .ok_or_else(|| Error::trouble("cannot resolve the HTTP redirect"))?;
    Ok(checked_url(&absolute)?.to_owned())
}

async fn body<B: Body<Data = Bytes> + Unpin>(
    mut res: Response<B>,
    uri: &str,
    purpose: Purpose,
) -> Result<Vec<u8>> {
    let shown = text::visible(uri);
    let status = res.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(Error::trouble(format!(
            "{shown} asks for sign-in ({}), which ob does not supply",
            status.as_u16()
        ))
        .hint(purpose.sign_in_hint()));
    }
    if !status.is_success() {
        return Err(Error::trouble(format!(
            "{shown} answered HTTP {}",
            status.as_u16()
        )));
    }
    let limit = JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    while let Some(frame) = res.body_mut().frame().await {
        let frame =
            frame.map_err(|_| Error::trouble(format!("cannot read the response from {shown}")))?;
        if let Some(chunk) = frame.data_ref() {
            if chunk.len() > limit - bytes.len() {
                return Err(Error::trouble(format!(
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
        assert_eq!(result, b"false");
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
            assert_eq!(error.status.code(), 2);
            assert_eq!(n, 1);
            assert!(!error.message.contains("secret"));
            if status == 401 || status == 403 {
                assert!(error.message.contains(&status.to_string()) && !error.lines.is_empty());
            }
        }
    }
    #[test]
    fn a_body_past_the_sdk_default_size_stops_before_json_admission() {
        let bytes = Bytes::from(vec![b' '; JsonLimits::default().max_bytes + 1]);
        let response = Response::new(Full::new(bytes));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let error = runtime
            .block_on(body(response, "https://test/schema", Purpose::Schema))
            .unwrap_err();
        assert_eq!(error.status.code(), 2);
        assert!(
            error
                .message
                .contains("https://test/schema served more than")
        );
    }
}
