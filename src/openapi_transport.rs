use crate::{
    kinds::{Carried, Exchange, Hop},
    network::proxy::{self, Route},
    service::prompt,
};
use dynamic_openapi_client_reqwest::{Client, advanced, proxy::Proxy};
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
    fn client(&self, route: Route) -> Result<Client, String> {
        let mut clients = self.clients.borrow_mut();
        if let Some(client) = clients.get(&route) {
            return Ok(client.clone());
        }
        let mut builder = Client::builder().user_agent(crate::network::USER_AGENT);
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

    async fn send(&self, request: &PreparedRequest, cancellation: Cancellation) -> Outcome {
        let client = proxy::route(request.target()).and_then(|route| self.client(route));
        match client {
            Ok(client) => advanced::execute(&client, request, cancellation).await,
            Err(failure) => unsent(failure, &cancellation),
        }
    }
}

impl Transport for Native {
    type Execution<'a> = Pin<Box<dyn Future<Output = Outcome> + 'a>>;

    fn execute(&self, request: PreparedRequest, cancellation: Cancellation) -> Self::Execution<'_> {
        Box::pin(async move {
            let url = Url::parse(request.target()).expect("the adapter prepared a canonical URL");
            let origin = url.origin().ascii_serialization();
            let refusal = if request.body().is_some()
                && let Some(previous) = Exchange::redirected_from(&origin)
            {
                confirm_redirect(&previous, &origin).await
            } else {
                None
            };
            let outcome = match refusal {
                Some(failure) => unsent(failure, &cancellation),
                None => self.send(&request, cancellation).await,
            };
            Exchange::record(hop(&request, origin, &outcome));
            outcome
        })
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
    match prompt::confirm(&question, false).await {
        Ok(true) => None,
        Ok(false) => Some(format!("redirect of the request body was declined; {sent}")),
        Err(_) => Some(format!(
            "could not read confirmation to redirect the request body; {sent}"
        )),
    }
}
