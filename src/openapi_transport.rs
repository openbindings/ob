use crate::{
    kinds::{Bound, CONNECT_FAILED, Carried, Exchange, Hop},
    network::{
        self,
        proxy::{self, Route},
    },
    service::{self, prompt},
};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, advanced, proxy::Proxy};
use openbindings_openapi::{
    Cancellation, Diagnostic, Outcome, Transport,
    diagnostics::{Code, DiagnosticReason, LimitKind},
    transport::{BodyState, DispatchEvidence, PreparedRequest},
};
use reqwest::Url;
use std::{cell::RefCell, collections::HashMap, future::Future, pin::Pin, time::Duration};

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
    /// client reports it, when one did: a connection that failed, within
    /// the connection limit or by missing it; a deadline the total set,
    /// when there is one; and a body the client cut off at its limit on a
    /// response body, which names that limit. A deadline without a total
    /// is the network's own, and is not named.
    fn reached(self, outcome: &Outcome) -> Option<Bound> {
        match outcome.host_error_detail() {
            Some(CONNECT_FAILED) => return Some(Bound::Connect(self.connect)),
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
            // An explicit all-schemes proxy either builds or fails. The
            // destination-specific decision has already been made by ob.
            let invalid = || format!("ob cannot use the proxy at {}", endpoint.authority());
            let url = Url::parse(&endpoint.uri.to_string()).map_err(|_| invalid())?;
            let mut proxy = Proxy::all(url).map_err(|_| invalid())?;
            if let Some(auth) = &endpoint.auth {
                proxy = proxy.custom_http_auth(auth.clone());
            }
            builder = builder.proxy(proxy);
        }
        let client = limits
            .configure(builder)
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
    ) -> Outcome {
        let url = Url::parse(request.target()).expect("the adapter prepared a canonical URL");
        let origin = url.origin().ascii_serialization();
        let refusal = if request.body().is_some()
            && let Some(previous) = Exchange::redirected_from(&origin)
        {
            confirm_redirect(&previous, &origin).await
        } else {
            None
        };
        let client = match refusal {
            Some(failure) => Err(failure),
            None => route.and_then(|route| self.client(route, limits, builder)),
        };
        let outcome = match client {
            Ok(client) => advanced::execute(&client, &request, cancellation).await,
            Err(failure) => unsent(failure, &cancellation),
        };
        let bound = limits.reached(&outcome);
        Exchange::record(hop(&request, origin, &outcome, bound));
        outcome
    }
}

impl Transport for Native {
    type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

    fn execute(&self, request: PreparedRequest, cancellation: Cancellation) -> Self::Execution<'_> {
        let route = proxy::route(request.target());
        let builder = Client::builder().user_agent(crate::network::USER_AGENT);
        Box::pin(self.execute_with(
            request,
            cancellation,
            route,
            RequestLimits::current(),
            builder,
        ))
    }
}

fn unsent(failure: String, cancellation: &Cancellation) -> Outcome {
    Outcome::not_dispatched(
        Diagnostic::new(Code::TransportFailure),
        cancellation.is_cancelled(),
        Some(failure.into()),
    )
}

fn hop(request: &PreparedRequest, origin: String, outcome: &Outcome, bound: Option<Bound>) -> Hop {
    let escape = |token: &str| token.replace('~', "~0").replace('/', "~1");
    let credentials = request
        .credential_schemes()
        .iter()
        .map(|scheme| Carried {
            scheme: scheme.clone(),
            context: Some(format!(
                "/credentials/{}/{}",
                escape(&origin),
                escape(scheme)
            )),
        })
        .collect();
    let mut hop = Hop {
        origin,
        status: outcome.status(),
        dispatched: outcome.dispatch() == DispatchEvidence::Dispatched,
        failure: outcome.host_error_detail().map(str::to_owned),
        bound,
        credentials,
    };
    // A request that made no connection sent nothing.
    hop.dispatched &= !hop.unconnected();
    hop
}

async fn confirm_redirect(previous: &str, origin: &str) -> Option<String> {
    let sent = format!("the earlier request to {previous} was already sent");
    if !Exchange::may_ask() || !prompt::interactive() {
        return Some(format!(
            "redirect would resend the request body to {origin} and needs confirmation at a terminal; {sent}"
        ));
    }
    let question = format!(
        "The earlier request to {previous} was already sent. Resend its body to {origin}? [y/N] "
    );
    match service::confirm_redirect(&question).await {
        Ok(true) => None,
        Ok(false) => Some(format!("redirect of the request body was declined; {sent}")),
        Err(_) => Some(format!(
            "could not read confirmation to redirect the request body; {sent}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dynamic_openapi_client::{
        Document, Limits,
        transport::{
            HeaderDelivery, HostCapabilities, Provenance, ResponseInput, TransportResult,
            UploadState,
        },
    };
    use std::sync::Arc;

    /// A request whose client keeps at most `body` bytes of a response body.
    fn read(body: usize) -> PreparedRequest {
        let document = Document::parse(
            br#"{"openapi":"3.1.0","info":{"title":"test","version":"1"},
            "servers":[{"url":"http://127.0.0.1:3210"}],
            "paths":{"/read":{"get":{"operationId":"read","responses":{"204":{"description":"done"}}}}}}"#,
            None,
            Limits {
                body_bytes: body,
                ..Limits::default()
            },
        ).unwrap();
        document
            .operation_id("read")
            .unwrap()
            .request()
            .prepare()
            .unwrap()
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
    /// a connection that failed, whether at once or by missing its
    /// deadline, reached the connection limit; a deadline reached the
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
            assert_eq!(limits.reached(outcome), reached, "{outcome:?}");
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
                }]
            );
        })
        .await;
    }
}
