use crate::{
    kinds::{
        Bound, CONNECT_FAILED, Carried, Exchange, Hop, MaskedRequest, RedirectConsent, Shown,
        credential_parts,
    },
    network::{
        self,
        proxy::{self, Route},
    },
    service::{self, prompt},
};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, SendProgress, advanced};
use openbindings_openapi::{
    Cancellation, Diagnostic, Outcome, Transport, TransportReport,
    diagnostics::{Code, DiagnosticReason, LimitKind},
    transport::{BodyState, DispatchEvidence, HeaderDelivery, PreparedRequest, Provenance},
};
use reqwest::Url;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    time::Duration,
};

/// The client's words for a request that passed its deadline before its
/// response, and for a response body that did. A connection, TLS and any
/// proxy tunnel included, that missed its own deadline failed to be made,
/// [CONNECT_FAILED], before any of the request was written.
const REQUEST_DEADLINE: &str = "request deadline exceeded";
const BODY_DEADLINE: &str = "response body deadline exceeded";
/// How long ob waits for a connection, TLS included, for one request: the
/// client's default, kept as ob's own limit so a message can name it. No
/// option lifts it; --timeout governs the rest of a request.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// ob's limits on one request, its host policy (OA31-112), set on the
/// client rather than left to the client's defaults, so a failure names the
/// one it reached ([Bound]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RequestLimits {
    /// Making the connection, TLS included.
    connect: Duration,
    /// The whole request, from connecting to the last byte of the
    /// response: ob's limit on reading a document by URL. None when ob
    /// invoke --timeout gives the call a deadline, which ob keeps instead.
    total: Option<Duration>,
}

impl RequestLimits {
    /// The limits of a request of the call being made.
    fn current() -> Self {
        Self {
            connect: CONNECT_LIMIT,
            total: (!service::has_deadline()).then_some(network::DEADLINE),
        }
    }
    fn configure(self, builder: ClientBuilder) -> ClientBuilder {
        // The client takes no absent total; one this long never passes
        // (the timer caps it at decades), so the call's deadline governs.
        builder
            .connect_timeout(self.connect)
            .timeout(self.total.unwrap_or(Duration::MAX))
    }
    /// The limit that ended a request whose outcome is `outcome`, as the
    /// client reports it, when one did: a connection that failed once the
    /// request had taken as long as the connection limit, which the client
    /// reports in its words for a cause it does not name, [CONNECT_FAILED],
    /// so one that failed sooner, or with a cause the client names, such as
    /// a refusal, names no limit; a deadline the total
    /// set, when there is one; and a body the client cut off at its limit
    /// on a response body, which names that limit. A deadline without a
    /// total is the network's own, and is not named.
    fn reached(self, outcome: &Outcome, took: Duration) -> Option<Bound> {
        match outcome.host_error_detail() {
            Some(CONNECT_FAILED) => {
                return (took >= self.connect).then_some(Bound::Connect(self.connect));
            }
            Some(REQUEST_DEADLINE | BODY_DEADLINE) => return self.total.map(Bound::Request),
            _ => {}
        }
        // Only a body cut short is read for its reason, which comes before
        // any parse.
        if outcome.body_state() != Some(BodyState::Truncated) {
            return None;
        }
        let incomplete = outcome.body_json().err()?;
        match (incomplete.code(), incomplete.reason()) {
            (
                Code::IncompleteBody,
                Some(DiagnosticReason::Limit {
                    kind: LimitKind::BodyBytes,
                    maximum,
                    ..
                }),
            ) => Some(Bound::Body(*maximum)),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Native {
    clients: RefCell<HashMap<(Route, RequestLimits), Client>>,
}

impl Native {
    fn client(
        &self,
        route: Route,
        limits: RequestLimits,
        mut builder: ClientBuilder,
    ) -> Result<Client, String> {
        let mut clients = self.clients.borrow_mut();
        let key = (route, limits);
        if let Some(client) = clients.get(&key) {
            return Ok(client.clone());
        }
        if let (Route::Proxy(endpoint), _) = &key {
            builder = builder.proxy(endpoint.proxy()?);
        }
        let client = limits
            .configure(builder.decode_gzip(true))
            .build()
            .map_err(|error| error.to_string())?;
        clients.insert(key, client.clone());
        Ok(client)
    }

    async fn execute_with(
        &self,
        request: PreparedRequest,
        cancellation: Cancellation,
        route: Result<Route, String>,
        limits: RequestLimits,
        builder: ClientBuilder,
        report: TransportReport,
    ) -> Outcome {
        service::invocation_checkpoint().await;
        let url = Url::parse(request.target()).expect("the adapter prepared a canonical URL");
        let origin = url.origin().ascii_serialization();
        noted(&request, &url, route.as_ref().ok());
        let proxy = match &route {
            Ok(Route::Proxy(endpoint)) => Some(endpoint.authority().to_owned()),
            _ => None,
        };
        let (previous, shown_origin) = Exchange::request_origins(&origin);
        let refusal = if request.body().is_some()
            && let Some(previous) = previous
        {
            confirm_redirect(&previous, &shown_origin).await
        } else {
            None
        };
        let client = match refusal {
            Some(reason) => {
                Exchange::stopped(reason);
                Err(reason.message().into())
            }
            None => route.and_then(|route| self.client(route, limits, builder)),
        };
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let method = request.method();
        let masked = masked_request(method.as_str(), path);
        if client.is_ok()
            && let Some(line) =
                crate::kinds::openapi_sending_notice(method.as_str(), &shown_origin).await
        {
            use std::io::Write;
            // Proceed with the call even when the diagnostic stream has closed.
            let _ = writeln!(crate::output::stderr(), "{line}");
        }
        let started = std::time::Instant::now();
        let (outcome, dispatched) = match client {
            Ok(client) => {
                // Client construction and redirect consent can take time.
                service::invocation_checkpoint().await;
                // The dispatch record shares the handle so it outlives this future
                // when the call's deadline or a signal drops the send.
                let progress = Rc::new(RefCell::new(SendProgress::default()));
                let dispatched = crate::kinds::dispatch_started(
                    &shown_origin,
                    &masked,
                    crate::kinds::safe_openapi_method(method.as_str()),
                    Some(crate::kinds::openapi_repeat_hint(&request)),
                    {
                        let progress = Rc::clone(&progress);
                        move || {
                            progress
                                .try_borrow_mut()
                                .map_or(true, |mut progress| progress.may_have_been_sent())
                        }
                    },
                );
                let deadline_cancelled = service::has_deadline().then(|| {
                    let flag = Rc::new(Cell::new(false));
                    let cancellation = cancellation.clone();
                    let observed = Rc::clone(&flag);
                    crate::kinds::finish_dispatch_on_deadline(move || {
                        observed.set(true);
                        cancellation.cancel();
                    });
                    flag
                });
                let outcome = execute_tracked(&client, &request, cancellation, &progress).await;
                if deadline_cancelled.is_some_and(|flag| flag.get()) {
                    // The pinned client checks cancellation while waiting for
                    // headers, reading the body and decoding it. Finish only
                    // the local wait, then let invoke report the deadline.
                    crate::kinds::dispatch_status(outcome.status());
                    std::future::pending::<()>().await;
                }
                (outcome, Some((dispatched, progress)))
            }
            Err(failure) => (unsent(failure, &cancellation), None),
        };
        let bound = limits.reached(&outcome, started.elapsed());
        let mut hop = hop(&request, origin, &outcome, bound, proxy);
        if let Some((dispatched, progress)) = dispatched {
            if outcome.cancelled() {
                hop.dispatched &= progress.borrow_mut().may_have_been_sent();
            }
            dispatched(hop.dispatched || hop.status.is_some());
        }
        let invalid_gzip = rejected_gzip(&request, &outcome);
        if invalid_gzip {
            report.invalid_content_coding();
        }
        Exchange::record_request(hop, masked);
        Exchange::observe_native_openapi_response(&request, &outcome, invalid_gzip);
        outcome
    }
}

#[expect(
    clippy::await_holding_refcell_ref,
    reason = "the handle tracks one send, and the interruption observer can tolerate a live borrow"
)]
async fn execute_tracked(
    client: &Client,
    request: &PreparedRequest,
    cancellation: Cancellation,
    progress: &RefCell<SendProgress>,
) -> Outcome {
    let mut progress = progress.borrow_mut();
    advanced::execute_tracked(client, request, cancellation, &mut progress).await
}

impl Transport for Native {
    type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

    fn execute(&self, request: PreparedRequest, cancellation: Cancellation) -> Self::Execution<'_> {
        self.execute_with_report(request, cancellation, TransportReport::default())
    }

    fn execute_with_report(
        &self,
        request: PreparedRequest,
        cancellation: Cancellation,
        report: TransportReport,
    ) -> Self::Execution<'_> {
        let route = proxy::route(request.target());
        let builder = Client::builder().user_agent(crate::network::USER_AGENT);
        Box::pin(self.execute_with(
            request,
            cancellation,
            route,
            RequestLimits::current(),
            builder,
            report,
        ))
    }
}

/// Where the OpenAPI kinds' context keeps credentials (OA31-126): every
/// string under it is one, keyed by origin and scheme.
const CREDENTIALS: &str = "/credentials";

/// With gzip enabled, the pinned client tries to decode a complete, nonempty
/// response if every coding is gzip or x-gzip. In that case it returns the
/// original wire body only when the decoder rejects it. A read or decode that
/// is interrupted or reaches a limit has a different body state.
fn rejected_gzip(request: &PreparedRequest, outcome: &Outcome) -> bool {
    if request.method().as_str() == "HEAD"
        || matches!(outcome.status(), Some(204 | 304))
        || outcome.header_delivery() != Some(HeaderDelivery::Complete)
        || outcome.body_state() != Some(BodyState::Complete)
        || outcome.provenance() != Some(Provenance::Wire)
        || !outcome.raw().is_some_and(|body| !body.is_empty())
    {
        return false;
    }
    let mut codings = outcome
        .headers()
        .into_iter()
        .flatten()
        .filter(|header| header.name().eq_ignore_ascii_case("content-encoding"))
        .flat_map(|header| header.value().split(|&byte| byte == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|coding| !coding.is_empty())
        .peekable();
    codings.peek().is_some()
        && codings.all(|coding| {
            coding.eq_ignore_ascii_case(b"gzip") || coding.eq_ignore_ascii_case(b"x-gzip")
        })
}

fn masked_request(method: &str, path: &str) -> MaskedRequest {
    let target = format!("{method} {path}");
    let mut values = Vec::new();
    if let Some((prefix, query)) = target.split_once('?') {
        let mut start = prefix.len() + 1;
        for pair in query.split('&') {
            if let Some((name, value)) = pair.split_once('=') {
                let value_at = start + name.len() + 1;
                values.push(value_at..value_at + value.len());
            }
            start += pair.len() + 1;
        }
    }
    let mask = Exchange::request_mask(&target, CREDENTIALS, values);
    let shown = mask(target.len());
    let without_query = target
        .split_once('?')
        .map(|(prefix, _)| mask(prefix.len()).text);
    MaskedRequest {
        full: shown.line(),
        preview: query_preview(&shown.text, &target, mask),
        without_query,
    }
}

/// Keep complete pairs up to the text limit. If masking covered any
/// delimiter, omit the query and count its pairs from the original URL.
fn query_preview(masked: &str, target: &str, mask: impl Fn(usize) -> Shown) -> Option<String> {
    const QUERY_SHOWN: usize = 256;
    let (path, query) = target.split_once('?')?;
    let prefix = mask(path.len());
    let suffix = &masked[prefix.text.len()..];
    let pairs = query.split('&').count();
    let visible = suffix
        .strip_prefix('?')
        .filter(|query| query.split('&').count() == pairs);
    let (preview, left) = match visible {
        Some(query) if query.len() <= QUERY_SHOWN => return None,
        Some(query) => {
            let end = query.as_bytes()[..=QUERY_SHOWN]
                .iter()
                .rposition(|&byte| byte == b'&');
            match end {
                Some(end) => (
                    format!("?{}&", &query[..end]),
                    query[end + 1..].split('&').count(),
                ),
                None => ("?".into(), pairs),
            }
        }
        None if suffix.len() <= QUERY_SHOWN => return None,
        None => (String::new(), pairs),
    };
    let noun = if left == 1 { "pair" } else { "pairs" };
    Some(format!(
        "{}{preview}... ({left} query {noun} omitted)",
        prefix.text
    ))
}

/// Note what a request carries that no diagnostics ob shows may repeat:
/// its credentials and the values it sends in a header, cookie or query
/// parameter.
fn noted(request: &PreparedRequest, url: &Url, route: Option<&Route>) {
    use dynamic_openapi_client::ParameterLocation;
    let parameters = request.operation().parameters().unwrap_or_default();
    crate::kinds::protect_prepared(request, &parameters, url);
    let declared: Vec<_> = parameters
        .iter()
        .filter(|p| {
            p.location() == ParameterLocation::Header
                && p.unsupported_reason() != Some(&dynamic_openapi_client::diagnostics::DiagnosticReason::IgnoredHeaderParameter)
        })
        .map(|p| p.name().to_ascii_lowercase())
        .collect();
    Exchange::withhold(carried(request, route, &declared));
    Exchange::sent(sent(request, &declared));
}

/// What a request carries as credentials beyond what the call's context
/// holds, which no diagnostics ob shows may repeat: each field the client
/// marks as credential-bearing, whole and, after an authorization scheme,
/// its credential alone, and the proxy's Basic authorization when the
/// request goes through a proxy that has one.
fn carried(request: &PreparedRequest, route: Option<&Route>, declared: &[String]) -> Vec<String> {
    let proxy = match route {
        Some(Route::Proxy(endpoint)) => endpoint.auth.as_ref(),
        _ => None,
    };
    let fields = (request.headers().iter())
        // The adapter also marks declared header parameters sensitive for
        // redirects. Their values go through the parameter floor in sent().
        // A header API key is also masked from the call's credential context.
        .filter(|h| {
            h.is_sensitive()
                && (h.name().eq_ignore_ascii_case("authorization")
                    || !declared
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(h.name())))
        })
        .map(|header| header.value())
        .chain(proxy.map(|auth| auth.as_bytes()));
    fields
        .map(String::from_utf8_lossy)
        .flat_map(|value| {
            credential_parts(&value)
                .into_iter()
                .map(|part| part.into_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// What a request sends in a header, cookie or query parameter, which a
/// response can echo, as a credential's echo is masked ([Exchange::sent]):
/// each declared header parameter's value, each pair's value in its
/// `Cookie` field and in its query, as sent and, where the request
/// percent-encoded it, decoded. Every cookie pair and query pair is a
/// parameter's or an API key's, since the kinds add no other (OA31-103).
/// A declared `Cookie` parameter's value need not be pairs, so the field and
/// each of its parts count whole.
/// ob's own fields, such as `Accept` and `Content-Type`, are no parameter's.
fn sent(request: &PreparedRequest, declared: &[String]) -> Vec<String> {
    let mut values = Vec::new();
    for header in request.headers() {
        let value = String::from_utf8_lossy(header.value());
        let whole = declared
            .iter()
            .any(|name| name.eq_ignore_ascii_case(header.name()));
        if header.name().eq_ignore_ascii_case("cookie") {
            for pair in value.split(';').map(str::trim) {
                crate::network::sent_pair(&mut values, pair);
                if whole {
                    values.push(pair.to_owned());
                }
            }
        }
        if whole {
            values.push(value.into_owned());
        }
    }
    crate::network::query_values(request.target(), &mut values);
    values.retain(|value| !value.is_empty());
    values
}

fn unsent(failure: String, cancellation: &Cancellation) -> Outcome {
    Outcome::not_dispatched(
        Diagnostic::new(Code::TransportFailure),
        cancellation.is_cancelled(),
        Some(failure.into()),
    )
}

fn hop(
    request: &PreparedRequest,
    origin: String,
    outcome: &Outcome,
    bound: Option<Bound>,
    proxy: Option<String>,
) -> Hop {
    let credentials = request
        .credential_schemes()
        .iter()
        .map(|scheme| Carried {
            scheme: scheme.clone(),
            context: Some(crate::kinds::openapi_credential_path(&origin, scheme)),
        })
        .collect();
    let mut hop = Hop {
        origin,
        status: outcome.status(),
        dispatched: outcome.dispatch() == DispatchEvidence::Dispatched,
        failure: outcome.host_error_detail().map(str::to_owned),
        bound,
        credentials,
        proxy,
    };
    // A request that made no connection sent nothing.
    hop.dispatched &= !hop.unconnected();
    hop
}

async fn confirm_redirect(previous: &str, origin: &str) -> Option<RedirectConsent> {
    if !Exchange::may_ask() || !prompt::interactive() {
        return Some(RedirectConsent::NeedsTerminal);
    }
    let question = format!(
        "The earlier request to {previous} was already sent. Resend its body to {origin}? [y/N] "
    );
    match service::confirm_call(&question, "").await {
        Ok(true) => None,
        Ok(false) => Some(RedirectConsent::Declined),
        Err(error) if error.terminal_input_ended() => Some(RedirectConsent::TerminalClosed),
        Err(_) => Some(RedirectConsent::TerminalUnavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dynamic_openapi_client::{
        Document, Header, Limits,
        transport::{
            HeaderDelivery, HostCapabilities, Provenance, ResponseInput, TransportResult,
            UploadState,
        },
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn the_query_bound_counts_pairs_even_when_delimiters_are_masked() {
        let value = "x".repeat(300);
        let target = format!("/items?one={value}&two=value");
        Exchange::observe(false, async {
            Exchange::withhold(["?".into(), "&".into()]);
            let request = masked_request("GET", &target);
            assert_eq!(
                request.full,
                format!("GET /items<masked>one={value}<masked>two=value")
            );
            assert_eq!(request.line(), "GET /items... (2 query pairs omitted)");
        })
        .await;
    }

    /// A request whose client keeps at most `body` bytes of a response body.
    fn read(body: usize) -> PreparedRequest {
        request_for("read", body)
    }

    fn request_for(operation: &str, body: usize) -> PreparedRequest {
        let document = Document::parse(
            br#"{"openapi":"3.1.0","info":{"title":"test","version":"1"},
            "servers":[{"url":"http://127.0.0.1:3210"}],
            "paths":{"/read":{"get":{"operationId":"read","responses":{"204":{"description":"done"}}},
            "head":{"operationId":"head","responses":{"204":{"description":"done"}}}}}}"#,
            None,
            Limits {
                body_bytes: body,
                ..Limits::default()
            },
        ).unwrap();
        document
            .operation_id(operation)
            .unwrap()
            .request()
            .prepare()
            .unwrap()
    }

    #[tokio::test]
    async fn only_complete_nonempty_gzip_wire_bodies_signal_decoder_rejection() {
        use BodyState::{Complete, Failed, Truncated};
        use Provenance::{Decoded, HostDelivered, Wire};
        let gzip = &b"gzip"[..];
        let data = &b"body"[..];
        let delivered = HeaderDelivery::Complete;
        for (operation, status, coding, bytes, state, provenance, delivery, rejected) in [
            ("read", 200, gzip, data, Complete, Wire, delivered, true),
            (
                "read",
                200,
                b"gzip, X-GZIP",
                data,
                Complete,
                Wire,
                delivered,
                true,
            ),
            ("read", 200, gzip, data, Complete, Decoded, delivered, false),
            (
                "read",
                200,
                gzip,
                data,
                Truncated,
                HostDelivered,
                delivered,
                false,
            ),
            ("read", 200, gzip, data, Truncated, Wire, delivered, false),
            ("read", 200, gzip, data, Failed, Wire, delivered, false),
            (
                "read",
                200,
                b"gzip, br",
                data,
                Complete,
                Wire,
                delivered,
                false,
            ),
            ("read", 200, b"", data, Complete, Wire, delivered, false),
            ("read", 200, gzip, b"", Complete, Wire, delivered, false),
            (
                "read",
                200,
                gzip,
                data,
                Complete,
                Wire,
                HeaderDelivery::Incomplete,
                false,
            ),
            ("head", 200, gzip, data, Complete, Wire, delivered, false),
            ("read", 204, gzip, data, Complete, Wire, delivered, false),
            ("read", 304, gzip, data, Complete, Wire, delivered, false),
        ] {
            let mut response = ResponseInput::new(
                status,
                vec![Header::new("content-encoding", coding)],
                Arc::from(bytes),
                state,
                provenance,
            );
            response.header_delivery = delivery;
            let request = request_for(operation, 64);
            let outcome = request
                .clone()
                .invoke(
                    Cancellation::default(),
                    &HostCapabilities::programmable(),
                    move |_, _| async move {
                        TransportResult {
                            upload: UploadState::Unknown,
                            response: Some(response),
                            error_detail: None,
                        }
                    },
                )
                .await;
            assert_eq!(
                rejected_gzip(&request, &outcome),
                rejected,
                "{operation}: {coding:?}, {outcome:?}"
            );
        }
        let failed = ended(Some(BODY_DEADLINE), b"", Complete).await;
        assert!(!rejected_gzip(&read(64), &failed));
    }

    /// The outcome of a request that failed with the client's words
    /// `detail`, or that a server answered with `bytes` of a body in
    /// `state`, under a limit of 4 bytes on a response body.
    async fn ended(
        detail: Option<&'static str>,
        bytes: &'static [u8],
        state: BodyState,
    ) -> Outcome {
        read(4)
            .invoke(
                Cancellation::default(),
                &HostCapabilities::programmable(),
                move |_, _| async move {
                    TransportResult {
                        upload: UploadState::Unknown,
                        response: detail.is_none().then(|| {
                            let mut response = ResponseInput::new(
                                200,
                                vec![],
                                Arc::from(bytes),
                                state,
                                Provenance::Wire,
                            );
                            response.header_delivery = HeaderDelivery::Complete;
                            response
                        }),
                        error_detail: detail.map(Arc::from),
                    }
                },
            )
            .await
    }

    /// ob names the limit a request reached from what the client reports:
    /// a connection that failed once the request had taken as long as the
    /// connection limit reached it, and one that failed sooner, such as one
    /// refused at once, reached none; a deadline reached the
    /// total, unless the call's own deadline replaces it, when it is the
    /// network's; and a body the client cut off at its limit names that
    /// limit, where one cut short otherwise names none.
    #[tokio::test]
    async fn the_limit_a_request_reached_is_the_one_the_client_reports() {
        let s = Duration::from_secs;
        let limits = RequestLimits {
            connect: s(10),
            total: Some(s(30)),
        };
        let given = RequestLimits {
            total: None,
            ..limits
        };
        let connect = Some(Bound::Connect(s(10)));
        let request = Some(Bound::Request(s(30)));
        let complete = BodyState::Complete;
        let unconnected = ended(Some(CONNECT_FAILED), b"", complete).await;
        let deadline = ended(Some(REQUEST_DEADLINE), b"", complete).await;
        let late_body = ended(Some(BODY_DEADLINE), b"", complete).await;
        let failed = ended(Some("request dispatch failed"), b"", complete).await;
        let cut = ended(None, b"[1,2", BodyState::Truncated).await;
        let short = ended(None, b"[1", BodyState::Truncated).await;
        let whole = ended(None, b"[1]", complete).await;
        let took = s(10);
        assert_eq!(limits.reached(&unconnected, s(1)), None);
        for (limits, outcome, reached) in [
            (limits, &unconnected, connect),
            (given, &unconnected, connect),
            (limits, &deadline, request),
            (limits, &late_body, request),
            (given, &deadline, None),
            (given, &late_body, None),
            (limits, &failed, None),
            (limits, &cut, Some(Bound::Body(4))),
            (limits, &short, None),
            (limits, &whole, None),
        ] {
            assert_eq!(limits.reached(outcome, took), reached, "{outcome:?}");
        }
        assert_eq!(RequestLimits::current(), limits, "outside ob invoke");
        assert!(given.configure(Client::builder()).build().is_ok());
    }

    #[tokio::test]
    async fn a_client_construction_failure_is_recorded_before_any_dispatch() {
        let request = read(Limits::default().body_bytes);
        let native = Native::default();
        let builder = Client::builder().user_agent("invalid\nvalue");
        let failure = match Client::builder().user_agent("invalid\nvalue").build() {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an invalid User-Agent built a client"),
        };
        Exchange::observe(false, async {
            let outcome = native
                .execute_with(
                    request,
                    Cancellation::default(),
                    Ok(Route::Direct),
                    RequestLimits::current(),
                    builder,
                    TransportReport::default(),
                )
                .await;
            assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
            assert_eq!(
                Exchange::current().unwrap().hops,
                vec![Hop {
                    origin: "http://127.0.0.1:3210".into(),
                    status: None,
                    dispatched: false,
                    failure: Some(failure),
                    bound: None,
                    credentials: vec![],
                    proxy: None,
                }]
            );
        })
        .await;
    }

    /// A transport that sends nothing: it checks each request with
    /// `check`, notes it as ob's own does, then answers with `status`,
    /// `Retry-After: 7` and `body`.
    struct Scripted {
        status: u16,
        body: &'static [u8],
        check: fn(&PreparedRequest),
    }

    /// The credentials the context holds were applied.
    fn applied(request: &PreparedRequest) {
        assert!(request.target().ends_with("/read?key=k%261"));
        let authorization = request
            .headers()
            .iter()
            .find(|h| h.name() == "Authorization");
        assert_eq!(
            authorization.map(|h| h.value()),
            Some(&b"Bearer tok-1/2"[..])
        );
    }

    impl Transport for Scripted {
        type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

        fn execute(
            &self,
            request: PreparedRequest,
            cancellation: Cancellation,
        ) -> Self::Execution<'_> {
            Box::pin(async move {
                (self.check)(&request);
                let url = Url::parse(request.target()).unwrap();
                let origin = url.origin().ascii_serialization();
                noted(&request, &Url::parse(request.target()).unwrap(), None);
                let (status, body) = (self.status, self.body);
                let outcome = request
                    .invoke(
                        cancellation,
                        &HostCapabilities::programmable(),
                        move |_, _| async move {
                            let headers = vec![
                                Header::new("Retry-After", "7"),
                                Header::new("Content-Type", "application/json"),
                            ];
                            let mut response = ResponseInput::new(
                                status,
                                headers,
                                Arc::from(body),
                                BodyState::Complete,
                                Provenance::Wire,
                            );
                            response.header_delivery = HeaderDelivery::Complete;
                            TransportResult {
                                upload: UploadState::Complete,
                                response: Some(response),
                                error_detail: None,
                            }
                        },
                    )
                    .await;
                Exchange::record_request(
                    hop(&request, origin, &outcome, None, None),
                    masked_request(
                        request.method().as_str(),
                        &url[url::Position::BeforePath..url::Position::AfterQuery],
                    ),
                );
                Exchange::observe_native_openapi_response(&request, &outcome, false);
                outcome
            })
        }
    }

    /// A call through the adapter that ends with its code for a status no
    /// binding maps, or for content that cannot become a value, leaves ob
    /// the response's diagnostics (OA31-134): the status with its
    /// Retry-After, and the content with every credential the call held
    /// masked, the bearer token in the form a JSON encoder escapes it and
    /// the query key as the request's URL carried it. The error carries
    /// none of it.
    #[tokio::test]
    async fn the_diagnostics_of_the_response_a_call_ended_on_are_kept_masked() {
        use openbindings_invocation::{
            BindingInvokerExt, BindingRequest, CancellationToken, Context, OutputEvent,
        };
        let document = serde_json::json!({
            "openbindings":"0.2.0", "operations":{"read":{}},
            "bindings":{"b":{"operation":"read","source":"s","data":{"method":"get","path":"/read"}}},
            "sources":{"s":{"kind":openbindings_openapi::KIND_31,"data":{"document":{
                "openapi":"3.1.0","info":{"title":"API","version":"1"},
                "servers":[{"url":"https://api.test"}],
                "components":{"securitySchemes":{
                    "bearer":{"type":"http","scheme":"bearer"},
                    "key":{"type":"apiKey","in":"query","name":"key"}}},
                "security":[{"bearer":[],"key":[]}],
                "paths":{"/read":{"get":{"responses":{"200":{"description":"done",
                    "content":{"application/json":{}}}}}}}
            }}}}
        });
        let document = openbindings::validate_document(document.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        let context = openbindings::JsonValue::parse(
            r#"{"credentials":{"https://api.test":{"bearer":"tok-1/2","key":"k&1"}}}"#,
        )
        .unwrap();
        let call = |status, body| {
            let (document, context) = (document.clone(), context.clone());
            Exchange::observe(false, async move {
                let registry = crate::kinds::registry_with_openapi(Scripted {
                    status,
                    body,
                    check: applied,
                });
                let provider = registry.get(openbindings_openapi::KIND_31).unwrap();
                let mut request = BindingRequest::new(document, "b");
                request.context = Some(Context::try_from(context).unwrap());
                let invocation = (provider.invoker().unwrap())
                    .invoke(request, CancellationToken::new())
                    .unwrap();
                let observed = invocation.control();
                let (mut input, mut output) = invocation.split();
                input.close();
                let mut error = None;
                while let Some(event) = output.next().await {
                    if let OutputEvent::Error(e) = event {
                        error = Some(e);
                    }
                }
                let why = provider.explain(
                    crate::kinds::CallEnd::Invocation {
                        completed_without_output: false,
                        error: error.as_ref(),
                        control: &observed,
                    },
                    None,
                );
                (error.unwrap(), why)
            })
        };
        let echo = br#"{"title":"Unavailable","auth":"Bearer tok-1\/2",
            "url":"https://api.test/read?key=k%261","key":"k&1"}"#;
        let (error, exchange) = call(503, echo).await;
        assert_eq!(
            (error.code(), error.data().is_none()),
            ("openbindings.openapi.status", true)
        );
        assert_eq!(
            exchange.words.as_deref(),
            Some(
                "GET /read?key=<masked>: https://api.test answered with status 503, Retry-After: 7: The final status 503 is not a 2xx (OA31-117). The service's response content may explain the status."
            )
        );
        assert_eq!(
            exchange
                .details
                .iter()
                .find(|s| s.starts_with("content:"))
                .map(String::as_str),
            Some(
                r#"content: {"title":"Unavailable","auth":"<masked>", "url":"https://api.test/read?key=<masked>","key":"<masked>"}"#
            )
        );
        let (error, exchange) = call(200, br#"{"auth":"tok-1/2""#).await;
        assert_eq!(
            (error.code(), error.data().is_none()),
            ("openbindings.openapi.response", true)
        );
        assert_eq!(
            exchange
                .details
                .iter()
                .find(|s| s.starts_with("content:"))
                .map(String::as_str),
            Some(r#"content: {"auth":"<masked>""#)
        );
    }

    /// The content ob shows of a failed response to a call with `parameters`.
    async fn content_shown(
        parameters: serde_json::Value,
        echo: &'static [u8],
        input: &'static str,
    ) -> Option<String> {
        use openbindings_invocation::{BindingInvokerExt, BindingRequest, CancellationToken};
        let document = serde_json::json!({
            "openbindings":"0.2.0", "operations":{"read":{}},
            "bindings":{"b":{"operation":"read","source":"s","data":{"method":"post","path":"/read"}}},
            "sources":{"s":{"kind":openbindings_openapi::KIND_31,"data":{"document":{
                "openapi":"3.1.0","info":{"title":"API","version":"1"},
                "servers":[{"url":"https://api.test"}],
                "paths":{"/read":{"post":{
                    "parameters":parameters,
                    "requestBody":{"content":{"application/json":{"schema":{"type":"object"}}}},
                    "responses":{"200":{"description":"done"}}}}}
            }}}}
        });
        let document = openbindings::validate_document(document.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        fn none(_: &PreparedRequest) {}
        let exchange = Exchange::observe(false, async move {
            let registry = crate::kinds::registry_with_openapi(Scripted {
                status: 422,
                body: echo,
                check: none,
            });
            let provider = registry.get(openbindings_openapi::KIND_31).unwrap();
            let request = BindingRequest::new(document, "b");
            let invocation = (provider.invoker().unwrap())
                .invoke(request, CancellationToken::new())
                .unwrap();
            let observed = invocation.control();
            let (mut sender, mut output) = invocation.split();
            sender
                .send(openbindings::JsonValue::parse(input).unwrap())
                .await
                .unwrap();
            sender.close();
            let mut error = None;
            while let Some(event) = output.next().await {
                if let openbindings_invocation::OutputEvent::Error(e) = event {
                    error = Some(e);
                }
            }
            let end = crate::kinds::CallEnd::Invocation {
                completed_without_output: false,
                error: error.as_ref(),
                control: &observed,
            };
            provider.explain(end, None)
        })
        .await;
        let mut details = exchange.details.into_iter();
        details.find(|s| s.starts_with("content:"))
    }

    /// A key a description declares as a header parameter is input, not a
    /// credential, and content can echo it as it echoes one (the kind's
    /// security considerations, section 13). Every value the call sent in a
    /// header, cookie or query parameter is masked in what ob shows of the
    /// response, as sent and as decoded, however short it is: page=1 masks
    /// every 1 in the content shown. Body values stay, and so do fields no
    /// parameter declares.
    #[tokio::test]
    async fn values_sent_in_a_header_cookie_or_query_parameter_are_masked() {
        let shown = content_shown(
            serde_json::json!([
                {"name":"Api-Key","in":"header","schema":{"type":"string"}},
                {"name":"Tag","in":"header","schema":{"type":"string"}},
                {"name":"session","in":"cookie","schema":{"type":"string"}},
                {"name":"filter","in":"query","schema":{"type":"string"}},
                {"name":"page","in":"query","schema":{"type":"string"}},
                {"name":"none","in":"query","schema":{"type":"string"}}
            ]),
            br#"{"key":"discourse-key-0123","tag":"abc def","empty":"","session":"s3ss10n-value","filter":"status:open now","raw":"status%3Aopen%20now","page":"1","body":"order A-17-long","type":"application/json"}"#,
            r#"{"header":{"Api-Key":"discourse-key-0123","Tag":"abc def"},"cookie":{"session":"s3ss10n-value"},
                "query":{"filter":"status:open now","page":"1","none":""},"body":{"order":"A-17-long"}}"#,
        )
        .await;
        assert_eq!(
            shown.as_deref(),
            Some(
                r#"content: {"key":"<masked>","tag":"<masked>","empty":"","session":"<masked>","filter":"<masked>","raw":"<masked>","page":"<masked>","body":"order A-<masked>7-long","type":"application/json"}"#
            )
        );
    }

    /// The value of a header parameter named Cookie is masked whole, since it
    /// need not be cookie pairs: a token can end in `=`.
    #[tokio::test]
    async fn a_cookie_header_parameter_is_masked_whole() {
        let cookie = serde_json::json!({"name":"Cookie","in":"header","schema":{"type":"string"}});
        let lang = serde_json::json!({"name":"lang","in":"cookie","schema":{"type":"string"}});
        let zone = serde_json::json!({"name":"zone","in":"cookie","schema":{"type":"string"}});
        assert_eq!(
            content_shown(
                serde_json::json!([cookie, lang]),
                br#"{"value":"abc==","part":"wxyz","pair":"sid=q","field":"abc==; wxyz; sid=q; lang=en"}"#,
                r#"{"header":{"Cookie":"abc==; wxyz; sid=q"},"cookie":{"lang":"en"},"body":{}}"#,
            )
            .await
            .as_deref(),
            Some(
                r#"content: {"value":"<masked>","part":"<masked>","pair":"<masked>","field":"<masked>"}"#
            )
        );
        // Without one, a pair's name still shows which cookie it was.
        assert_eq!(
            content_shown(
                serde_json::json!([lang, zone]),
                br#"{"field":"lang=en"}"#,
                r#"{"cookie":{"lang":"en","zone":"utc"},"body":{}}"#,
            )
            .await
            .as_deref(),
            Some(r#"content: {"field":"lang=<masked>"}"#)
        );
    }
}
