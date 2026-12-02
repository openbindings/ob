use crate::{
    kinds::{Bound, Carried, Exchange, Hop},
    network::{
        self,
        proxy::{self, Route},
    },
    service::{self, prompt},
};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, advanced, proxy::Proxy};
use openbindings_openapi::{
    Cancellation, Diagnostic, Outcome, Transport,
    diagnostics::Code,
    transport::{BodyState, DispatchEvidence, PreparedRequest},
};
use reqwest::Url;
use std::{cell::RefCell, collections::HashMap, future::Future, pin::Pin, time::Duration};
use tokio::time::Instant;

const CONNECT_FAILED: &str = "connection or TLS establishment failed";
/// The client's words for a request that passed a deadline before its
/// response, and for a response body that did.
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
    /// The limit that ended a request whose outcome is `outcome`, after
    /// `waited`, when one did; `body` is the client's limit on a response
    /// body, which truncates one longer. The client says only that a
    /// deadline passed, not which. The total passes no sooner than its
    /// duration. The connection limit, which is shorter, passes at its own,
    /// so a deadline that passed from then until well before the total
    /// could not have been the total's, and nothing was connected to. One
    /// that passed at another time is the network's own, and neither limit
    /// is named.
    fn reached(self, outcome: &Outcome, waited: Duration, body: usize) -> Option<Bound> {
        if outcome.body_state() == Some(BodyState::Truncated) {
            return Some(Bound::Body(body));
        }
        let total = self.total.filter(|total| waited >= *total);
        let connecting = self.connect..self.connect * 2;
        match outcome.host_error_detail() {
            Some(REQUEST_DEADLINE | BODY_DEADLINE) if total.is_some() => total.map(Bound::Request),
            Some(REQUEST_DEADLINE) if connecting.contains(&waited) => {
                Some(Bound::Connect(self.connect))
            }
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
        let started = Instant::now();
        let outcome = match client {
            Ok(client) => advanced::execute(&client, &request, cancellation).await,
            Err(failure) => unsent(failure, &cancellation),
        };
        let body = crate::kinds::openapi_options().limits.body_bytes;
        let bound = limits.reached(&outcome, started.elapsed(), body);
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
    let failure = outcome.host_error_detail();
    let unconnected = failure == Some(CONNECT_FAILED) || matches!(bound, Some(Bound::Connect(_)));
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
    Hop {
        origin,
        status: outcome.status(),
        dispatched: outcome.dispatch() == DispatchEvidence::Dispatched && !unconnected,
        failure: failure.map(str::to_owned),
        bound,
        credentials,
    }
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
        transport::{HostCapabilities, Provenance, ResponseInput, TransportResult, UploadState},
    };
    use std::sync::Arc;

    fn read() -> PreparedRequest {
        let document = Document::parse(
            br#"{"openapi":"3.1.0","info":{"title":"test","version":"1"},
            "servers":[{"url":"http://127.0.0.1:3210"}],
            "paths":{"/read":{"get":{"operationId":"read","responses":{"204":{"description":"done"}}}}}}"#,
            None,
            Limits::default(),
        ).unwrap();
        document
            .operation_id("read")
            .unwrap()
            .request()
            .prepare()
            .unwrap()
    }

    /// The outcome of a request that failed with the client's words
    /// `detail`, or that a server answered with a body in `state`.
    async fn ended(detail: Option<&'static str>, state: BodyState) -> Outcome {
        read()
            .invoke(
                Cancellation::default(),
                &HostCapabilities::programmable(),
                move |_, _| async move {
                    TransportResult {
                        upload: UploadState::Unknown,
                        response: detail.is_none().then(|| {
                            ResponseInput::new(200, vec![], Arc::from([]), state, Provenance::Wire)
                        }),
                        error_detail: detail.map(Arc::from),
                    }
                },
            )
            .await
    }

    /// The client names no deadline, so ob tells its limits apart by when
    /// the request ended: the connection limit from its own duration until
    /// well before the total, the total from its duration; a deadline that
    /// passed at another time is the network's. With a deadline of the
    /// call's own there is no total, and a body the client cut short
    /// reached the limit on a response body.
    #[tokio::test]
    async fn the_limit_a_request_reached_is_told_by_when_it_ended() {
        let s = Duration::from_secs;
        let limits = RequestLimits {
            connect: s(10),
            total: Some(s(30)),
        };
        let given = RequestLimits {
            total: None,
            ..limits
        };
        let deadline = ended(Some(REQUEST_DEADLINE), BodyState::Complete).await;
        let late_body = ended(Some(BODY_DEADLINE), BodyState::Complete).await;
        let refused = ended(Some(CONNECT_FAILED), BodyState::Complete).await;
        let cut = ended(None, BodyState::Truncated).await;
        let whole = ended(None, BodyState::Complete).await;
        let connect = Some(Bound::Connect(s(10)));
        let request = Some(Bound::Request(s(30)));
        for (limits, outcome, waited, reached) in [
            (limits, &deadline, s(10), connect),
            (limits, &deadline, s(30), request),
            (limits, &deadline, s(3), None),
            (limits, &deadline, s(25), None),
            (limits, &late_body, s(30), request),
            (limits, &late_body, s(12), None),
            (limits, &refused, s(10), None),
            (given, &deadline, s(10), connect),
            (given, &deadline, s(60), None),
            (given, &late_body, s(60), None),
            (limits, &cut, s(1), Some(Bound::Body(7))),
            (limits, &whole, s(31), None),
        ] {
            assert_eq!(
                limits.reached(outcome, waited, 7),
                reached,
                "after {waited:?}"
            );
        }
        assert_eq!(RequestLimits::current(), limits, "outside ob invoke");
        assert!(given.configure(Client::builder()).build().is_ok());
    }

    #[tokio::test]
    async fn a_client_construction_failure_is_recorded_before_any_dispatch() {
        let request = read();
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
