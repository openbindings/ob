//! Native HTTP/1.1 exchange for a prepared request. Use the pinned reqwest
//! companion's restrictions on targets, headers, replay and redirects. The
//! host callback lets ob supply bounded decoded bytes and their provenance.
use crate::network::coding;
use dynamic_openapi_client::{
    Cancellation, Diagnostic, Header, Outcome,
    diagnostics::Code,
    transport::{
        BodyState, HeaderDelivery, HeaderFidelity, HostCapabilities, PreparedRequest, Provenance,
        ResponseAdmission, ResponseInput, TransportResult, UploadState,
    },
};
use std::{
    error::Error,
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

const FORBIDDEN: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
];

pub(super) fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .tls_backend_rustls()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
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
        .no_zstd()
        .http1_only()
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .http1_max_headers(256)
        .user_agent(crate::network::USER_AGENT)
}

pub(super) async fn execute(
    client: &reqwest::Client,
    prepared: &PreparedRequest,
    cancellation: Cancellation,
) -> Outcome {
    if let Err(error) = cancellation.check() {
        return Outcome::not_dispatched(error, true, None);
    }
    let capabilities = &capabilities();
    if let Err(error) = capabilities.admit(prepared) {
        return Outcome::not_dispatched(
            error,
            cancellation.is_cancelled(),
            Some(Arc::from("native request profile refused")),
        );
    }
    let request = match backend_request(prepared) {
        Ok(request) => request,
        Err(detail) => {
            return Outcome::not_dispatched(
                Diagnostic::new(Code::HostCapability),
                cancellation.is_cancelled(),
                Some(Arc::from(detail)),
            );
        }
    };
    prepared
        .invoke(cancellation, capabilities, |dispatch, cancellation| {
            let admission = dispatch.response_admission();
            let mut request = request;
            let body = dispatch.body();
            // Hyper omits the length for empty bodies and for absent content.
            let zero_length = match body {
                Some(body) => body.is_empty(),
                None => matches!(
                    *request.method(),
                    reqwest::Method::POST | reqwest::Method::PUT | reqwest::Method::PATCH
                ),
            };
            if zero_length {
                request.headers_mut().insert(
                    reqwest::header::CONTENT_LENGTH,
                    reqwest::header::HeaderValue::from_static("0"),
                );
            }
            if let Some(body) = body {
                *request.body_mut() = Some(bytes::Bytes::from_owner(body.clone()).into());
            }
            exchange(client, request, admission, cancellation)
        })
        .await
}
// Inspect borrowed lengths before Header::new allocates either name or value.
// One next() beyond the entry limit distinguishes EOF from a known omission.
// Stop at the first inadmissible field: its syntax and the remaining tail are
// unclassified, and no total omitted count can be inferred from them.
fn collect_headers<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    entry_limit: usize,
    byte_limit: usize,
) -> (Vec<Header>, HeaderDelivery) {
    let mut headers = Vec::new();
    let mut bytes = 0usize;
    for (name, value) in entries {
        let total = bytes
            .checked_add(name.len())
            .and_then(|n| n.checked_add(value.len()));
        let Some(total) = total.filter(|n| *n <= byte_limit && headers.len() < entry_limit) else {
            return (headers, HeaderDelivery::Incomplete);
        };
        if headers.len() == headers.capacity() {
            let capacity = headers.capacity().saturating_mul(2).max(1).min(entry_limit);
            headers.reserve_exact(capacity - headers.len());
        }
        headers.push(Header::new(name, value));
        bytes = total;
    }
    (headers, HeaderDelivery::Complete)
}

fn capabilities() -> HostCapabilities {
    HostCapabilities {
        encoded_dot_segments: false,
        forbidden_headers: FORBIDDEN.iter().map(|name| (*name).to_owned()).collect(),
        ..HostCapabilities::programmable()
    }
}

fn backend_request(prepared: &PreparedRequest) -> Result<reqwest::Request, &'static str> {
    let url = reqwest::Url::parse(prepared.target()).map_err(|_| "target is not representable")?;
    if url.as_str() != prepared.target()
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("target would be normalized by the native HTTP stack");
    }
    let _: http::Uri = prepared
        .target()
        .parse()
        .map_err(|_| "target is not an HTTP URI")?;
    let method = reqwest::Method::from_bytes(prepared.method().as_str().as_bytes())
        .map_err(|_| "method is not representable")?;
    let mut request = reqwest::Request::new(method, url);
    for header in prepared.headers() {
        let name = reqwest::header::HeaderName::from_bytes(header.name().as_bytes())
            .map_err(|_| "header name is not representable")?;
        let mut value = reqwest::header::HeaderValue::from_bytes(header.value())
            .map_err(|_| "header value is not representable")?;
        value.set_sensitive(header.is_sensitive());
        request.headers_mut().append(name, value);
    }
    request
        .headers_mut()
        .entry(reqwest::header::ACCEPT_ENCODING)
        .or_insert(reqwest::header::HeaderValue::from_static(coding::ACCEPT));
    Ok(request)
}

fn failed(
    response: Option<ResponseInput>,
    upload: UploadState,
    detail: &'static str,
) -> TransportResult {
    TransportResult {
        response,
        upload,
        error_detail: Some(Arc::from(detail)),
    }
}

fn request_error(error: &reqwest::Error) -> &'static str {
    if error.is_connect() {
        connection_error(error)
    } else if error.is_timeout() {
        "request deadline exceeded"
    } else {
        "request dispatch failed"
    }
}

// Check connection errors first so a connect deadline keeps its own classification.
// Return fixed details without exposing the backend's URLs or error text.
fn connection_error(error: &reqwest::Error) -> &'static str {
    let mut source = error.source();
    while let Some(cause) = source {
        let io_error = cause.downcast_ref::<io::Error>();
        if cause.is::<rustls::Error>() {
            return "TLS establishment failed";
        }
        if io_error.is_some_and(|error| error.kind() == io::ErrorKind::ConnectionRefused) {
            return "connection refused";
        }
        // The pinned hyper-util wraps resolver errors in a private ConnectError
        // whose Display is this fixed string, independent of the OS resolver.
        if cause.to_string() == "dns error" {
            return "DNS resolution failed";
        }
        // io::Error::source can skip its wrapped error, such as a rustls error.
        source = match io_error.and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => cause.source(),
        };
    }
    "connection or TLS establishment failed"
}

async fn exchange(
    client: &reqwest::Client,
    request: reqwest::Request,
    admission: ResponseAdmission,
    cancellation: Cancellation,
) -> TransportResult {
    if cancellation.is_cancelled() {
        return failed(
            None,
            UploadState::NotStarted,
            "local cancellation before backend execution",
        );
    }
    let cancelled = cancellation.cancelled();
    tokio::pin!(cancelled);
    let head = request.method() == reqwest::Method::HEAD;
    let mut response = tokio::select! {
        biased;
        () = &mut cancelled => return failed(None, UploadState::Unknown, "local cancellation during request"),
        result = client.execute(request) => match result {
            Ok(response) => response,
            Err(error) => return failed(None, UploadState::Unknown, request_error(&error)),
        },
    };
    let status = response.status().as_u16();
    let (headers, header_delivery) = collect_headers(
        response
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes())),
        admission.header_entries(),
        admission.header_bytes(),
    );
    let limit = admission.body_bytes();
    let mut bytes = Vec::new();
    let (state, detail) = loop {
        let chunk = tokio::select! {
            biased;
            () = &mut cancelled => break (BodyState::Failed, Some("local cancellation during response body")),
            result = response.chunk() => result,
        };
        match chunk {
            Ok(None) => break (BodyState::Complete, None),
            Ok(Some(chunk)) => {
                let available = limit - bytes.len();
                if chunk.len() > available {
                    bytes.extend_from_slice(&chunk[..available]);
                    break (BodyState::Truncated, None);
                }
                bytes.extend_from_slice(&chunk);
            }
            Err(error) => {
                break (
                    BodyState::Failed,
                    Some(if error.is_timeout() {
                        "response body deadline exceeded"
                    } else {
                        "response body delivery failed"
                    }),
                );
            }
        }
    };
    let layers = coding::gzip_layers(
        response
            .headers()
            .get_all(reqwest::header::CONTENT_ENCODING)
            .iter()
            .map(|v| v.as_bytes()),
    );
    let mut provenance = Provenance::Wire;
    let (bytes, state, detail) = if let Some(layers @ 1..) = layers
        && state == BodyState::Complete
        && !head
        && !matches!(status, 204 | 304)
    {
        match coding::decode(bytes, layers, limit) {
            Ok(mut decoded) => {
                provenance = Provenance::Decoded;
                let state = if decoded.len() > limit {
                    decoded.truncate(limit);
                    BodyState::Truncated
                } else {
                    BodyState::Complete
                };
                (decoded, state, None)
            }
            Err(_) => (
                Vec::new(),
                BodyState::Failed,
                Some("invalid gzip response body"),
            ),
        }
    } else {
        (bytes, state, detail)
    };
    TransportResult {
        response: Some({
            let mut response = ResponseInput::new(status, headers, bytes.into(), state, provenance);
            response.header_fidelity = HeaderFidelity::HostProcessed;
            response.header_delivery = header_delivery;
            response
        }),
        upload: UploadState::Unknown,
        error_detail: detail.map(Arc::from),
    }
}
