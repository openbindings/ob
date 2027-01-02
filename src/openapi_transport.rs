use crate::{
    kinds::{
        Bound, CONNECT_FAILED, Carried, Exchange, Hop, MaskedRequest, RedirectConsent, Shown,
        credential_parts,
    },
    network::{
        address::{Barred, Outside},
        proxy::{self, Route},
    },
    service::{self, prompt},
};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, SendProgress, advanced};
use openbindings_openapi::{
    Cancellation, Diagnostic, Header, Outcome, Transport, TransportReport,
    diagnostics::{Code, DiagnosticReason, LimitKind},
    transport::{
        BodyState, DispatchEvidence, HeaderDelivery, HostCapabilities, PreparedRequest, Provenance,
        ResponseInput, StreamEvidence, TransportResult, UploadState,
    },
};
use reqwest::Url;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// The client's words for a request that passed a deadline before its
/// response. A connection, TLS and any proxy tunnel included, that missed its
/// own deadline failed to be made, [CONNECT_FAILED], before any of the request
/// was written.
const REQUEST_DEADLINE: &str = "request deadline exceeded";
/// How long ob waits for a connection, TLS included, for one request: the
/// client's default, kept as ob's own limit so a message can name it. No
/// option lifts it; --timeout governs the rest of a request.
pub(crate) const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// ob's limits on one request, its host policy (OA31-112), set on the
/// client rather than left to the client's defaults, so a failure names the
/// one it reached ([Bound]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RequestLimits {
    /// Making the connection, TLS included.
    connect: Duration,
    /// From connecting until the status and headers of the response are there,
    /// as long as ob's limit on reading a document by URL. A response can go on
    /// for as long as it likes, as a live stream does. None when ob invoke
    /// --timeout gives the call a deadline, which ob keeps instead.
    answer: Option<Duration>,
}

impl RequestLimits {
    /// The limits of a request of the call being made.
    fn current() -> Self {
        Self {
            connect: CONNECT_LIMIT,
            answer: service::answer_limit(),
        }
    }
    fn configure(self, builder: ClientBuilder) -> ClientBuilder {
        // The client's own deadline is one for the whole exchange, and it takes
        // no absent one. One this long never passes (the timer caps it at decades).
        builder.connect_timeout(self.connect).timeout(Duration::MAX)
    }
    /// The limit that ended a request whose outcome is `outcome`, as the
    /// client reports it, when one did: a connection that failed once the
    /// request had taken as long as the connection limit, which the client
    /// reports in its words for a cause it does not name, [CONNECT_FAILED],
    /// so one that failed sooner, or with a cause the client names, such as
    /// a refusal, names no limit; ob's own on the wait for an answer, when there
    /// is one; and a body the client cut off at its limit
    /// on a response body, which names that limit. Another deadline is the
    /// network's own, and is not named.
    fn reached(self, outcome: &Outcome, took: Duration) -> Option<Bound> {
        match outcome.host_error_detail() {
            Some(CONNECT_FAILED) => {
                return (took >= self.connect).then_some(Bound::Connect(self.connect));
            }
            Some(REQUEST_DEADLINE) => return self.answer.map(Bound::Answer),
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

/// What a client is kept for. The names are those of an interface that ob reads from
/// an address.
type Kept = (Route, RequestLimits, Option<Outside>);

#[derive(Default)]
pub(crate) struct Native {
    clients: RefCell<HashMap<Kept, (Client, Option<Outside>)>>,
}

impl Native {
    fn client(
        &self,
        route: Route,
        limits: RequestLimits,
        names: Option<Outside>,
        mut builder: ClientBuilder,
    ) -> Result<(Client, Option<Outside>), String> {
        let mut clients = self.clients.borrow_mut();
        let key = (route, limits, names);
        if let Some(client) = clients.get(&key) {
            return Ok(client.clone());
        }
        if let Route::Proxy(endpoint) = &key.0 {
            builder = builder.proxy(endpoint.proxy()?);
        }
        if let Some(names) = &key.2 {
            builder = builder.dns_resolver(Arc::new(names.clone()));
        }
        let client = limits
            .configure(builder.decode_gzip(true))
            .build()
            .map_err(|error| error.to_string())?;
        let client = (client, key.2.clone());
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
        mut report: TransportReport,
    ) -> Outcome {
        service::invocation_checkpoint().await;
        // The address rule is about the calls of an interface, so whoever sends has to
        // say if this is none.
        let from = service::handed_out();
        let known = from.as_ref().map_err(ToString::to_string);
        let route = known.and(route);
        let from = from.ok().flatten();
        let url = Url::parse(request.target()).expect("the adapter prepared a canonical URL");
        let origin = url.origin().ascii_serialization();
        noted(&request, &url, route.as_ref().ok());
        let proxy = match &route {
            Ok(Route::Proxy(endpoint)) => Some(endpoint.authority().to_owned()),
            _ => None,
        };
        let (previous, shown_origin) = Exchange::request_origins(&origin);
        // The connection to a proxy is no call of the interface.
        let names = (from.as_ref())
            .filter(|_| matches!(route, Ok(Route::Direct)))
            .map(|from| from.resolver(&url));
        let barred = from
            .zip(route.as_ref().ok())
            .and_then(|(from, route)| from.bars_on(&url, route));
        if let Some(why) = barred.filter(|_| previous.is_none()) {
            service::bar_call(&shown_origin, why);
        }
        let refusal = if let Some(why) = barred {
            Some(RedirectConsent::Barred(why.message()))
        } else if request.body().is_some()
            && let Some(previous) = &previous
        {
            confirm_redirect(previous, &shown_origin).await
        } else {
            None
        };
        let client = match refusal {
            Some(reason) => {
                Exchange::stopped(reason, barred.map(|_| service::saved_file_hint()));
                Err(reason.message().into())
            }
            None => route.and_then(|route| self.client(route, limits, names, builder)),
        };
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let method = request.method();
        let masked = masked_request(method.as_str(), path);
        if client.is_ok() && request.ignored_reference() {
            crate::kinds::tell_first(|| {
                crate::kinds::openapi_reference_notice(&request.operation())
            })
            .await;
        }
        if client.is_ok()
            && let Some(line) =
                crate::kinds::openapi_sending_notice(method.as_str(), &shown_origin).await
        {
            use std::io::Write;
            // Proceed with the call even when the diagnostic stream has closed.
            let _ = writeln!(crate::output::stderr(), "{line}");
        }
        // Only the host knows whether the person would repeat a graph.
        // A safe method here says nothing about its other steps.
        let repeat = if crate::run::Run::here().step().is_none() {
            crate::kinds::openapi_repeat_hint(&request)
        } else if crate::kinds::safe_openapi_method(request.operation().method().as_str()) {
            "This HTTP request asked for no change. Other steps may have acted. Check their effects before repeating the graph."
        } else {
            "This HTTP request and other steps may have taken effect. Check their effects before repeating the graph."
        };
        let started = std::time::Instant::now();
        let (outcome, dispatched) = match client {
            Ok((client, names)) => {
                // Client construction and redirect consent can take time.
                service::invocation_checkpoint().await;
                // The dispatch record shares the handle so it outlives this future
                // when the call's deadline or a signal drops the send.
                let progress = Rc::new(RefCell::new(SendProgress::default()));
                let dispatched = crate::kinds::dispatch_started(
                    &shown_origin,
                    &masked,
                    crate::kinds::safe_openapi_method(method.as_str()),
                    Some(repeat),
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
                let mut outcome = answered(
                    &client,
                    &request,
                    cancellation,
                    limits.answer,
                    &progress,
                    &mut report,
                )
                .await;
                if deadline_cancelled.is_some_and(|flag| flag.get()) {
                    crate::kinds::dispatch_status(outcome.status());
                    // The pinned client checks cancellation while waiting for
                    // headers, reading the body and decoding it. It can also
                    // hold a complete response while the rest of the request
                    // is still being sent: the call finishes with that.
                    if outcome.error().is_none()
                        && outcome.body_state() == Some(BodyState::Complete)
                    {
                        service::answered_by_deadline();
                    } else {
                        // Finish only the local wait, then let invoke report
                        // the deadline.
                        std::future::pending::<()>().await;
                    }
                }
                // The name leads inside, which only the connection could tell. An answer
                // that arrived counts for more.
                if outcome.upload() == UploadState::NotStarted
                    && names.is_some_and(|names| names.has_refused(&url))
                {
                    let reason = RedirectConsent::Barred(Barred::Inside.message());
                    match previous {
                        None => service::bar_call(&shown_origin, Barred::Inside),
                        Some(_) => Exchange::stopped(reason, Some(service::saved_file_hint())),
                    }
                    outcome = unsent(reason.message().into(), &Cancellation::default());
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
        Exchange::observe_native_openapi_response(&request, &outcome, invalid_gzip, repeat);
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
    report: &mut TransportReport,
    arrived: &Cell<Arrived>,
) -> Outcome {
    let mut progress = progress.borrow_mut();
    let mut observer = Reported { report, arrived };
    advanced::execute_tracked_observed(client, request, cancellation, &mut progress, &mut observer)
        .await
}

/// How much of an answer is there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arrived {
    Nothing,
    /// Its status and headers, and this many bytes of the body are to come, where
    /// the headers say how many.
    Headers(Option<u64>),
}
impl Arrived {
    const WHOLE: Self = Self::Headers(Some(0));
}

/// The exchange, which ends where no answer has begun within `limit`. A server can
/// also answer in full and never read the rest of the request. The client waits for
/// that until its deadline, and ob until this limit.
async fn answered(
    client: &Client,
    request: &PreparedRequest,
    cancellation: Cancellation,
    limit: Option<Duration>,
    progress: &RefCell<SendProgress>,
    report: &mut TransportReport,
) -> Outcome {
    let arrived = Cell::new(Arrived::Nothing);
    let Some(limit) = limit else {
        return execute_tracked(client, request, cancellation, progress, report, &arrived).await;
    };
    let own = Cancellation::default();
    let passed = async {
        tokio::time::sleep(limit).await;
        let mut whole = false;
        loop {
            match arrived.get() {
                Arrived::Nothing => break,
                // Its end takes a moment to be seen.
                Arrived::WHOLE if whole => break,
                now => whole = now == Arrived::WHOLE,
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let exchange = execute_tracked(client, request, own.clone(), progress, report, &arrived);
    let (mut exchange, mut passed) = (std::pin::pin!(exchange), std::pin::pin!(passed));
    tokio::select! {
        biased;
        outcome = &mut exchange => return outcome,
        () = cancellation.cancelled() => {
            own.cancel();
            return exchange.await;
        }
        () = &mut passed => own.cancel(),
    }
    let ended = exchange.await;
    let error_detail = match ended.status() {
        None => Some(REQUEST_DEADLINE.into()),
        Some(_) => ended.host_error_detail().map(Into::into),
    };
    let result = TransportResult {
        upload: ended.upload(),
        response: received(&ended),
        error_detail,
    };
    // It is ob's limit that ended it, and nobody cancelled the call.
    let host = HostCapabilities::programmable();
    (request.clone())
        .invoke(cancellation, &host, async |_, _| result)
        .await
}

/// The response in an outcome, as a host gives it.
fn received(outcome: &Outcome) -> Option<ResponseInput> {
    let bytes = outcome.raw().or_else(|| outcome.stream_prefix())?;
    let mut response = ResponseInput::new(
        outcome.status()?,
        outcome.headers()?.to_vec(),
        bytes.into(),
        outcome.body_state()?,
        outcome.provenance()?,
    );
    response.stream = outcome.streamed_bytes().map(|offered| StreamEvidence {
        offered,
        limit: outcome.stream_limit(),
    });
    response.header_fidelity = outcome.header_fidelity()?;
    response.header_delivery = outcome.header_delivery()?;
    Some(response)
}

/// The adapter's report for one exchange, offered what the client reads:
/// the diagnostic prefix it keeps, chosen once the headers are complete,
/// and each admitted chunk before the next read. The client holds the
/// call's deadline and cancellation over each wait. When the report keeps
/// a prefix, the outcome carries that prefix alone, never as a whole body.
struct Reported<'a> {
    report: &'a mut TransportReport,
    arrived: &'a Cell<Arrived>,
}

/// How much ob keeps of a response read one record or event at a time, for its
/// diagnostics. The adapter's bound is for a whole response, and a stream can
/// stay open for hours.
const STREAM_PREFIX: usize = 64 * 1024;

impl advanced::ResponseObserver for Reported<'_> {
    fn retain_prefix(&mut self, status: u16, headers: &[Header]) -> Option<usize> {
        let named = |name: &str| {
            let mut all = headers.iter();
            all.find(|header| header.name().eq_ignore_ascii_case(name))
                .map(|header| header.value())
        };
        let left = match named("content-encoding") {
            _ if matches!(status, 204 | 304) => Some(0),
            // A chunk is of the decoded body, and the length of the coded one.
            Some(_) => None,
            None => named("content-length")
                .and_then(|value| str::from_utf8(value).ok()?.trim().parse().ok()),
        };
        self.arrived.set(Arrived::Headers(left));
        let kept = self.report.retain_prefix(status, headers)?;
        Some(kept.min(STREAM_PREFIX))
    }

    async fn chunk(&mut self, status: u16, headers: &[Header], bytes: &[u8]) -> bool {
        let goes_on = self.report.chunk(status, headers, bytes).await;
        if let Arrived::Headers(Some(left)) = self.arrived.get() {
            let left = left.saturating_sub(bytes.len() as u64);
            self.arrived.set(Arrived::Headers(Some(left)));
        }
        goes_on
    }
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
/// is interrupted or reaches a limit has a different body state. A response
/// observed with a prefix has no raw body: a decoder that rejects it fails
/// the body instead, with the client's own label.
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

pub(crate) fn masked_request(method: &str, path: &str) -> MaskedRequest {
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
    let mask = Exchange::request_mask(&target, method.len() + 1, CREDENTIALS, values);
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
    use dynamic_openapi_client::{Document, Limits};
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

    /// A request whose client reads at most `body` bytes of a response body.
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
                stream_bytes: body,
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
        let failed = ended(Some("response body delivery failed"), b"", Complete).await;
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
    /// refused at once, reached none; a deadline reached ob's on the wait for an
    /// answer, unless the call's own deadline replaces it, when it is the
    /// network's; and a body the client cut off at its limit names that
    /// limit, where one cut short otherwise names none.
    #[tokio::test]
    async fn the_limit_a_request_reached_is_the_one_the_client_reports() {
        let s = Duration::from_secs;
        let limits = RequestLimits {
            connect: s(10),
            answer: Some(s(30)),
        };
        let given = RequestLimits {
            answer: None,
            ..limits
        };
        let connect = Some(Bound::Connect(s(10)));
        let request = Some(Bound::Answer(s(30)));
        let complete = BodyState::Complete;
        let unconnected = ended(Some(CONNECT_FAILED), b"", complete).await;
        let deadline = ended(Some(REQUEST_DEADLINE), b"", complete).await;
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
            (given, &deadline, None),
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
        let call = Exchange::observe(false, async {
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
        });
        asks_delegate(call).await;
    }

    /// Whoever sends says for which interface it is, or that it is for none. ob sends
    /// nothing otherwise, and a task of its own has forgotten what the call knew.
    #[tokio::test]
    async fn a_request_that_nobody_knows_the_interface_of_is_not_sent() {
        let send = async || {
            let native = Native::default();
            let request = read(Limits::default().body_bytes);
            let call = native.execute_with(
                request,
                Cancellation::default(),
                Ok(Route::Direct),
                RequestLimits::current(),
                Client::builder(),
                TransportReport::default(),
            );
            let outcome = Exchange::observe(false, call).await;
            assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
            outcome.host_error_detail().map(str::to_owned)
        };
        let lost = "ob lost track of the interface that this is for, so it sent nothing";
        assert_eq!(send().await.as_deref(), Some(lost));
        let apart = async {
            let apart = tokio::task::spawn_local(async move { send().await });
            assert_eq!(apart.await.unwrap().as_deref(), Some(lost));
        };
        tokio::task::LocalSet::new()
            .run_until(service::in_a_call(apart))
            .await;
    }
    /// The requests of these tests are for no interface.
    async fn asks_delegate<T>(work: impl Future<Output = T>) -> T {
        service::without_a_call(service::OwnRequest::AsksDelegate, work).await
    }

    /// A name that leads to this computer gets no connection in a call of an interface
    /// from an address, and in any other call it does. The clients are apart.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn a_name_that_leads_here_is_not_called_from_an_address() {
        use crate::{network::address::HandedOut, service::in_a_call_from};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!(
            "http://leads-here.test:{}",
            listener.local_addr().unwrap().port()
        );
        let source = serde_json::json!({"openapi":"3.1.0","info":{"title":"t","version":"1"},
            "servers":[{"url":origin}],
            "paths":{"/":{"get":{"operationId":"get","responses":{"200":{"description":"done"}}}}}});
        let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
        let native = Native::default();
        let call = async || {
            Exchange::observe(false, async {
                let request = document.operation_id("get").unwrap().request();
                native
                    .execute_with(
                        request.prepare().unwrap(),
                        Cancellation::default(),
                        Ok(Route::Direct),
                        RequestLimits::current(),
                        Client::builder(),
                        TransportReport::default(),
                    )
                    .await
            })
            .await
        };
        let by = |text: &str, peer: Option<std::net::IpAddr>| {
            HandedOut::by(&Url::parse(text).unwrap(), peer).unwrap()
        };
        let far = by("https://api.example.com/obi.json", None);
        let outcome = in_a_call_from(far, call()).await;
        assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
        assert_eq!(outcome.host_error_detail(), Some(Barred::Inside.message()));
        let nobody = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(nobody.is_err(), "a connection came");
        // The host and port that handed out the JSON, read from this computer.
        let own = by(&origin, Some([127, 0, 0, 1].into()));
        let answer = async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let done = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(done).await.unwrap();
        };
        let (outcome, ()) = tokio::join!(in_a_call_from(own, call()), answer);
        assert_eq!(outcome.status(), Some(200), "{outcome:?}");
    }

    /// The outcome of a GET with a limit of a second on the wait for an answer, of
    /// which the service sends each part and then waits as long as is said.
    async fn answers(parts: &[(&str, Duration)]) -> Outcome {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = serde_json::json!({"openapi":"3.1.0","info":{"title":"t","version":"1"},
            "servers":[{"url":format!("http://{}", listener.local_addr().unwrap())}],
            "paths":{"/":{"get":{"operationId":"get","responses":{"200":{"description":"done"}}}}}});
        let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
        let request = document.operation_id("get").unwrap().request();
        let request = request.prepare().unwrap();
        let limits = RequestLimits {
            connect: CONNECT_LIMIT,
            answer: Some(Duration::from_secs(1)),
        };
        let serve = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            for (part, wait) in parts {
                // The client may be gone.
                let _ = stream.write_all(part.as_bytes()).await;
                tokio::time::sleep(*wait).await;
            }
        };
        let native = Native::default();
        let call = Exchange::observe(false, async {
            native
                .execute_with(
                    request,
                    Cancellation::default(),
                    Ok(Route::Direct),
                    limits,
                    Client::builder(),
                    TransportReport::default(),
                )
                .await
        });
        tokio::join!(serve, asks_delegate(call)).1
    }

    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn the_limit_is_on_the_wait_for_an_answer_and_not_on_its_body() {
        let (later, now) = (Duration::from_millis(1500), Duration::ZERO);
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n";
        let whole = answers(&[(head, later), ("one", later), ("two", now)]).await;
        assert!(whole.error().is_none() && !whole.cancelled(), "{whole:?}");
        assert_eq!(whole.raw(), Some(&b"onetwo"[..]));

        // A part of the headers is no answer.
        let late = answers(&[(&head[..20], later), (&head[20..], now), ("onetwo", now)]).await;
        assert_eq!((late.status(), late.cancelled()), (None, false), "{late:?}");
        assert_eq!(late.host_error_detail(), Some(REQUEST_DEADLINE));
        assert_eq!(late.dispatch(), DispatchEvidence::Dispatched);
    }

    /// Without --timeout, ob's limit ends the rest of an upload whose service
    /// answered early and stopped reading, and the complete response stands.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn the_total_during_an_upload_keeps_a_complete_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const LENGTH: usize = 8 << 20;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = serde_json::json!({"openapi":"3.1.0","info":{"title":"t","version":"1"},
            "servers":[{"url":format!("http://{}", listener.local_addr().unwrap())}],
            "paths":{"/":{"post":{"operationId":"put",
                "requestBody":{"content":{"application/octet-stream":{}}},
                "responses":{"200":{"description":"done"}}}}}});
        let limits = Limits {
            body_bytes: LENGTH,
            ..Limits::default()
        };
        let document = Document::parse(source.to_string(), None, limits).unwrap();
        let body: Arc<[u8]> = vec![b'x'; LENGTH].into();
        let request = document.operation_id("put").unwrap().request();
        let request = request.raw_body(body).prepare().unwrap();
        let limits = RequestLimits {
            connect: CONNECT_LIMIT,
            answer: Some(Duration::from_secs(2)),
        };
        let serve = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nkept";
            stream.write_all(answer).await.unwrap();
            stream
        };
        let native = Native::default();
        let call = Exchange::observe(false, async {
            native
                .execute_with(
                    request,
                    Cancellation::default(),
                    Ok(Route::Direct),
                    limits,
                    Client::builder(),
                    TransportReport::default(),
                )
                .await
        });
        let (_stream, outcome) = tokio::join!(serve, asks_delegate(call));
        assert!(outcome.error().is_none() && !outcome.cancelled());
        assert_eq!(outcome.raw(), Some(&b"kept"[..]));
        assert_eq!(outcome.upload(), UploadState::Incomplete);
        assert_eq!(limits.reached(&outcome, Duration::from_secs(2)), None);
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
                Exchange::observe_native_openapi_response(
                    &request,
                    &outcome,
                    false,
                    crate::kinds::openapi_repeat_hint(&request),
                );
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
                "GET /read?key=<masked>: https://api.test answered with status 503, Retry-After: 7, so the call did not succeed (OA31-117). The service's response content may explain the status."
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

    /// A body the adapter kept only a prefix of is never read as whole,
    /// even when it completed and the prefix is valid JSON: it has no raw
    /// body, so ob claims no decoder rejection. A stream has no limit in
    /// ob, so one the client cut names no limit on a response body.
    #[tokio::test]
    async fn a_prefix_kept_for_diagnostics_is_never_read_as_a_whole_body() {
        use BodyState::{Complete, Truncated};
        use dynamic_openapi_client::transport::{StreamEvidence, StreamLimit};
        let s = Duration::from_secs;
        let limits = RequestLimits {
            connect: s(10),
            answer: Some(s(30)),
        };
        for (coding, offered, prefix, state, provenance, limit) in [
            (None, 1, &b"7"[..], Complete, Provenance::Wire, None),
            (
                Some("gzip"),
                4,
                &b"7"[..],
                Complete,
                Provenance::Decoded,
                None,
            ),
            (
                None,
                4,
                &b"7\n"[..],
                Truncated,
                Provenance::Wire,
                Some(StreamLimit::Wire),
            ),
            (
                Some("gzip"),
                4,
                &b"7"[..],
                Truncated,
                Provenance::HostDelivered,
                Some(StreamLimit::Decoded),
            ),
        ] {
            let request = read(4);
            let outcome = request
                .clone()
                .invoke(
                    Cancellation::default(),
                    &HostCapabilities::programmable(),
                    move |_, _| async move {
                        let mut headers = vec![Header::new("content-type", "application/jsonl")];
                        headers.extend(coding.map(|c| Header::new("content-encoding", c)));
                        let mut response =
                            ResponseInput::new(200, headers, Arc::from(prefix), state, provenance);
                        response.stream = Some(StreamEvidence { offered, limit });
                        response.header_delivery = HeaderDelivery::Complete;
                        TransportResult {
                            upload: UploadState::Unknown,
                            response: Some(response),
                            error_detail: None,
                        }
                    },
                )
                .await;
            assert!(outcome.raw().is_none(), "{outcome:?}");
            assert!(outcome.body_json().is_err(), "{outcome:?}");
            assert_eq!(
                outcome.stream_prefix().map(|kept| kept.to_vec()),
                Some(prefix.to_vec()),
                "{outcome:?}"
            );
            assert!(!rejected_gzip(&request, &outcome), "{outcome:?}");
            assert_eq!(limits.reached(&outcome, s(0)), None, "{outcome:?}");
        }
    }

    /// An OBI whose binding `b` lists records from `origin` through a 3.2
    /// source. The pointer applies to one decoded response value.
    fn records(origin: &str, pointer: &str) -> openbindings::ConformantDocument {
        let record = serde_json::json!({"type":"object","properties":{"n":{"type":"integer"}}});
        let document = serde_json::json!({
            "openbindings":"0.2.0", "operations":{"list":{}},
            "bindings":{"b":{"operation":"list","source":"s",
                "data":{"method":"get","path":"/items","output":{"pointer":pointer}}}},
            "sources":{"s":{"kind":openbindings_openapi::KIND_32,"data":{"document":{
                "openapi":"3.2.0","info":{"title":"Records","version":"1"},
                "servers":[{"url":origin}],
                "paths":{"/items":{"get":{"responses":{"200":{"description":"records",
                    "content":{
                        "application/json":{"schema":{"type":"array","items":record}},
                        "application/jsonl":{"itemSchema":record}}}}}}}
            }}}}
        });
        openbindings::validate_document(document.to_string())
            .unwrap()
            .conformant()
            .unwrap()
    }

    /// Answer one request on `listener` with status 200, `fields`, and
    /// each part in chunked transfer coding, each after its gate opens.
    async fn answer(
        listener: tokio::net::TcpListener,
        fields: &str,
        parts: Vec<(Option<tokio::sync::oneshot::Receiver<()>>, Vec<u8>)>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut buffer = [0; 1024];
            let n = stream.read(&mut buffer).await.unwrap();
            assert_ne!(n, 0, "the request ended before its head did");
            request.extend_from_slice(&buffer[..n]);
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\n{fields}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        for (gate, part) in parts {
            if let Some(gate) = gate {
                // A closed gate means the caller is done: stop writing.
                if gate.await.is_err() {
                    return;
                }
            }
            stream
                .write_all(format!("{:x}\r\n", part.len()).as_bytes())
                .await
                .unwrap();
            stream.write_all(&part).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.flush().await.unwrap();
        }
        stream.write_all(b"0\r\n\r\n").await.unwrap();
    }

    /// Each value binding `b` of [records] answers through ob's own
    /// transport, compact as ob invoke prints it. `first` hears of the
    /// first value as it arrives. The call must complete.
    async fn outputs_through(
        transport: impl Transport + 'static,
        origin: &str,
        pointer: &str,
        mut first: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Vec<String> {
        use openbindings_invocation::{
            BindingInvokerExt, BindingRequest, CancellationToken, OutputEvent,
        };
        let kind = openbindings_openapi::KIND_32;
        let document = records(origin, pointer);
        let call = Exchange::observe(false, async move {
            let registry = crate::kinds::registry_with_openapi(transport);
            let provider = registry.for_invoke(kind).unwrap();
            let invocation = (provider.invoker().unwrap())
                .invoke(BindingRequest::new(document, "b"), CancellationToken::new())
                .unwrap();
            let (mut input, mut output) = invocation.split();
            input.close();
            let mut values = Vec::new();
            loop {
                match output.next().await {
                    Some(OutputEvent::Output(value)) => {
                        values.push(crate::text::compact(&value.text()));
                        if let Some(first) = first.take() {
                            first.send(()).unwrap();
                        }
                    }
                    Some(OutputEvent::Complete) => return values,
                    Some(OutputEvent::Error(error)) => {
                        panic!("{kind}: {} after {values:?}", error.code())
                    }
                    Some(_) => {}
                    None => panic!("{kind}: no terminal event after {values:?}"),
                }
            }
        });
        asks_delegate(call).await
    }

    /// Serve `parts` as the body of one call through [records].
    async fn served(pointer: &str, fields: &str, parts: Vec<Vec<u8>>) -> Vec<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let parts = parts.into_iter().map(|part| (None, part)).collect();
        let (_, values) = tokio::join!(
            answer(listener, fields, parts),
            outputs_through(Native::default(), &origin, pointer, None)
        );
        values
    }

    const JSON: &str = "Content-Type: application/json\r\n";
    const JSONL: &str = "Content-Type: application/jsonl\r\n";

    /// The first record's output reaches ob before the body ends: the
    /// server holds back the second record, and the end, until ob has the
    /// first value. A transport that waited for the end would never get it.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn a_record_sequence_delivers_its_first_output_before_the_body_ends() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (first, gate) = tokio::sync::oneshot::channel();
        let parts = vec![
            (None, b"{\"n\":2}\n".to_vec()),
            (Some(gate), b"{\"n\":5}\n".to_vec()),
        ];
        let call = async {
            tokio::join!(
                answer(listener, JSONL, parts),
                outputs_through(Native::default(), &origin, "/n", Some(first)),
            )
        };
        let (_, values) = tokio::time::timeout(Duration::from_secs(10), call)
            .await
            .expect("the first output waited for the end of the body");
        assert_eq!(values, ["2", "5"]);
    }

    /// ob's transport, noting how much of a stream its outcome holds.
    struct Noting(Rc<Native>, Rc<std::cell::Cell<Option<usize>>>);

    impl Transport for Noting {
        type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

        fn execute(&self, _: PreparedRequest, _: Cancellation) -> Self::Execution<'_> {
            unreachable!("the adapter asks for a report")
        }

        fn execute_with_report(
            &self,
            request: PreparedRequest,
            cancellation: Cancellation,
            report: TransportReport,
        ) -> Self::Execution<'_> {
            Box::pin(async move {
                let outcome = self
                    .0
                    .execute_with_report(request, cancellation, report)
                    .await;
                self.1.set(outcome.stream_prefix().map(<[u8]>::len));
                outcome
            })
        }
    }

    /// A stream can stay open for hours, so ob keeps only its beginning.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn a_stream_is_kept_only_up_to_the_diagnostic_prefix() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let line = format!(
            "{{\"n\":2,\"pad\":\"{}\"}}\n",
            "a".repeat(STREAM_PREFIX / 2)
        );
        let parts = (0..4).map(|_| (None, line.clone().into_bytes())).collect();
        let kept = Rc::default();
        let transport = Noting(Rc::default(), Rc::clone(&kept));
        let (_, values) = tokio::join!(
            answer(listener, JSONL, parts),
            outputs_through(transport, &origin, "/n", None),
        );
        assert_eq!(values, ["2", "2", "2", "2"]);
        assert_eq!(kept.get(), Some(STREAM_PREFIX));
    }

    /// Select n on each JSON Lines record, 2 then 5. The same records in
    /// one JSON array permit selecting the second record's n once, yielding 5.
    /// An empty JSON Lines body has no record and answers no value. Records
    /// split across chunks and a gzip coding, removed as the body arrives,
    /// change none of it.
    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn a_record_sequence_maps_each_record_and_a_whole_body_once() {
        use std::io::Write;
        for (media, pointer, fields, body, expected) in [
            (
                "jsonl",
                "/n",
                JSONL,
                &b"{\"n\":2}\n{\"n\":5}\n"[..],
                &["2", "5"][..],
            ),
            (
                "json",
                "/1/n",
                JSON,
                &b"[{\"n\":2},{\"n\":5}]"[..],
                &["5"][..],
            ),
        ] {
            let split = vec![
                body[..3].to_vec(),
                body[3..11].to_vec(),
                body[11..].to_vec(),
            ];
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gzip.write_all(body).unwrap();
            let gzip = gzip.finish().unwrap();
            let gzipped = vec![
                gzip[..gzip.len() / 2].to_vec(),
                gzip[gzip.len() / 2..].to_vec(),
            ];
            let coded = &format!("{fields}Content-Encoding: gzip\r\n");
            assert_eq!(
                served(pointer, fields, vec![body.to_vec()]).await,
                expected,
                "{media}"
            );
            assert_eq!(
                served(pointer, fields, split).await,
                expected,
                "{media}: split"
            );
            assert_eq!(
                served(pointer, coded, gzipped).await,
                expected,
                "{media}: gzip"
            );
        }
        let none: &[&str] = &[];
        assert_eq!(served("/n", JSONL, vec![]).await, none, "jsonl: empty");
    }
}
