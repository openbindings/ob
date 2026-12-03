//! Supply a location-only entry's original bytes to the selected native role.
use crate::{
    kinds::{self, KindFailure, KindRefusal, ProviderError},
    network,
    openapi_transport::Native,
};
use openbindings::JsonValue;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, InvocationError,
    ProviderIo,
};
use openbindings_kind_description::{CheckFailure, CheckResult, CheckSourceRequest, SourceChecker};
use openbindings_openapi::{OpenApi, PreRequest};
use openbindings_source_pull::{PullFailure, PullOutcome, PullRequest, SourcePuller};
use std::{cell::RefCell, future::Future, io, pin::Pin, rc::Rc};

type Api = Rc<OpenApi<Native>>;
type Task<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

struct Hosted {
    embedded: Api,
    // The adapter that made the call can explain a refusal without retrieving again.
    last: RefCell<Result<Api, String>>,
}

pub(crate) fn registry() -> kinds::Registry {
    let base = kinds::registry_with_openapi(Native::default());
    let embedded = Rc::new(
        OpenApi::new(kinds::openapi_options())
            .expect("valid ob options")
            .with_transport(Native::default()),
    );
    let host = Rc::new(Hosted {
        last: RefCell::new(Ok(embedded.clone())),
        embedded,
    });
    let mut registry = kinds::Registry::default();
    for provider in base.iter() {
        let explained = host.clone();
        registry.register(
            provider
                .clone()
                .with_checker(host.clone())
                .with_puller(host.clone(), 0)
                .with_invoker(host.clone(), 0)
                .with_refusal_reason(Rc::new(move |request, input| {
                    match &*explained.last.borrow() {
                        Ok(api) => match api.pre_request(request, input) {
                            Ok(PreRequest::Refused(reason)) => Some(KindRefusal {
                                code: format!("openbindings.openapi.{}", reason.code()),
                                words: reason.to_string(),
                            }),
                            _ => None,
                        },
                        Err(why) => Some(KindRefusal {
                            code: "ERR_DOCUMENT_UNREADABLE".into(),
                            words: why.clone(),
                        }),
                    }
                })),
        );
    }
    registry
}

impl Hosted {
    async fn adapter(&self, data: Option<JsonValue>) -> io::Result<Api> {
        let Some(data) = data else {
            return Ok(self.embedded.clone());
        };
        let Some(uri) = data.get("location").and_then(|v| v.as_str()) else {
            return Ok(self.embedded.clone());
        };
        // Leave malformed data and unsupported URI schemes to the adapter's check.
        if data.get("document").is_some()
            || network::checked_url(uri).is_err()
            || uri.contains('#')
            || data.view().members().into_iter().flatten().any(|m| {
                !m.name
                    .as_str()
                    .is_some_and(|n| n == "location" || n.starts_with("x-"))
            })
        {
            return Ok(self.embedded.clone());
        }
        let failed = |e: network::Failure| {
            io::Error::other(KindFailure::new("ERR_DOCUMENT_UNREADABLE", e.message))
        };
        let client = network::client().map_err(failed)?;
        let served = network::get(
            &client,
            uri,
            network::Purpose::Description,
            network::DEADLINE,
        )
        .await
        .map_err(failed)?;
        // location_documents carries bytes at the URI as written (OA31-016).
        // A different final URI would give relative references the wrong base
        // (OA31-018). Embedding via --from retains the final retrieval URI.
        if served.uri != uri {
            return Err(io::Error::other(KindFailure::new(
                "ERR_DOCUMENT_UNREADABLE",
                format!(
                    "{} redirected to {}; use --from to embed the description with its final location",
                    crate::text::public_url(uri),
                    crate::text::public_url(&served.uri)
                ),
            )));
        }
        let mut options = kinds::openapi_options();
        options
            .location_documents
            .insert(uri.to_owned(), served.bytes.into());
        Ok(Rc::new(
            OpenApi::new(options)
                .map_err(ProviderError::into_io)?
                .with_transport(Native::default()),
        ))
    }

    async fn binding(&self, request: &BindingRequest) -> Result<Api, InvocationError> {
        let data = request
            .interface
            .binding(&request.binding)
            .and_then(|b| b.source().data());
        let api = self.adapter(data).await;
        *self.last.borrow_mut() = api.as_ref().map(Rc::clone).map_err(ToString::to_string);
        api.map_err(|_| InvocationError::refused())
    }
}
impl SourceChecker for Hosted {
    type Error = io::Error;
    type Check<'a> = Task<'a, Result<CheckResult, CheckFailure<io::Error>>>;
    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        control: CancellationToken,
    ) -> Self::Check<'_> {
        Box::pin(async move {
            let api = self
                .adapter(request.data())
                .await
                .map_err(CheckFailure::Operational)?;
            api.handle_check_source(request, control)
                .await
                .map_err(|e| e.map_error(ProviderError::into_io))
        })
    }
}
impl SourcePuller for Hosted {
    type Error = io::Error;
    type Pull<'a> = Task<'a, Result<PullOutcome, PullFailure<io::Error>>>;
    fn handle_pull_source(
        &self,
        request: PullRequest,
        control: CancellationToken,
    ) -> Self::Pull<'_> {
        Box::pin(async move {
            let data = request
                .interface()
                .source(request.source())
                .and_then(|s| s.data());
            let api = self.adapter(data).await.map_err(PullFailure::Operational)?;
            api.handle_pull_source(request, control)
                .await
                .map_err(|e| e.map_error(ProviderError::into_io))
        })
    }
}
impl BindingInvoker for Hosted {
    type Invoke<'a> = Task<'a, Result<(), InvocationError>>;
    type Preflight<'a> = Task<'a, Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            self.binding(&request)
                .await?
                .handle_invoke(request, io, control)
                .await
        })
    }
    fn handle_preflight<'a>(
        &'a self,
        request: BindingRequest,
        control: CancellationToken,
    ) -> Self::Preflight<'a> {
        Box::pin(async move {
            self.binding(&request)
                .await?
                .handle_preflight(request, control)
                .await
        })
    }
}
