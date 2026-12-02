use crate::{
    kinds::{Carried, Exchange, Hop},
    network::proxy::{self, Route},
    service::{self, prompt},
};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, advanced, proxy::Proxy};
use openbindings_openapi::{
    Cancellation, Diagnostic, Outcome, Transport,
    diagnostics::Code,
    transport::{DispatchEvidence, PreparedRequest},
};
use reqwest::Url;
use std::{cell::RefCell, collections::HashMap, future::Future, pin::Pin};

const CONNECT_FAILED: &str = "connection or TLS establishment failed";

#[derive(Default)]
pub(crate) struct Native {
    clients: RefCell<HashMap<Route, Client>>,
}

impl Native {
    fn client(&self, route: Route, mut builder: ClientBuilder) -> Result<Client, String> {
        let mut clients = self.clients.borrow_mut();
        if let Some(client) = clients.get(&route) {
            return Ok(client.clone());
        }
        if let Route::Proxy(endpoint) = &route {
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
        let client = builder.build().map_err(|error| error.to_string())?;
        clients.insert(route, client.clone());
        Ok(client)
    }

    async fn execute_with(
        &self,
        request: PreparedRequest,
        cancellation: Cancellation,
        route: Result<Route, String>,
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
            None => route.and_then(|route| self.client(route, builder)),
        };
        let outcome = match client {
            Ok(client) => advanced::execute(&client, &request, cancellation).await,
            Err(failure) => unsent(failure, &cancellation),
        };
        Exchange::record(hop(&request, origin, &outcome));
        outcome
    }
}

impl Transport for Native {
    type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

    fn execute(&self, request: PreparedRequest, cancellation: Cancellation) -> Self::Execution<'_> {
        let route = proxy::route(request.target());
        let builder = Client::builder().user_agent(crate::network::USER_AGENT);
        Box::pin(self.execute_with(request, cancellation, route, builder))
    }
}

fn unsent(failure: String, cancellation: &Cancellation) -> Outcome {
    Outcome::not_dispatched(
        Diagnostic::new(Code::TransportFailure),
        cancellation.is_cancelled(),
        Some(failure.into()),
    )
}

fn hop(request: &PreparedRequest, origin: String, outcome: &Outcome) -> Hop {
    let failure = outcome.host_error_detail();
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
        dispatched: outcome.dispatch() == DispatchEvidence::Dispatched
            && failure != Some(CONNECT_FAILED),
        failure: failure.map(str::to_owned),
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
    use dynamic_openapi_client::{Document, Limits};

    #[tokio::test]
    async fn a_client_construction_failure_is_recorded_before_any_dispatch() {
        let document = Document::parse(
            br#"{"openapi":"3.1.0","info":{"title":"test","version":"1"},
            "servers":[{"url":"http://127.0.0.1:3210"}],
            "paths":{"/read":{"get":{"operationId":"read","responses":{"204":{"description":"done"}}}}}}"#,
            None,
            Limits::default(),
        ).unwrap();
        let request = document
            .operation_id("read")
            .unwrap()
            .request()
            .prepare()
            .unwrap();
        let native = Native::default();
        let builder = Client::builder().user_agent("invalid\nvalue");
        let failure = match Client::builder().user_agent("invalid\nvalue").build() {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an invalid User-Agent built a client"),
        };
        Exchange::observe(false, async {
            let outcome = native
                .execute_with(request, Cancellation::default(), Ok(Route::Direct), builder)
                .await;
            assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
            assert_eq!(
                Exchange::current().unwrap().hops,
                vec![Hop {
                    origin: "http://127.0.0.1:3210".into(),
                    status: None,
                    dispatched: false,
                    failure: Some(failure),
                    credentials: vec![],
                }]
            );
        })
        .await;
    }
}
