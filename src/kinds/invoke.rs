use super::{Provider, Registry};
use openbindings_context::ContextChallenge;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, InvocationError, InvocationSupport,
    ProviderIo,
};
use std::{future::Future, pin::Pin};
impl InvocationSupport for Registry {
    fn can_invoke(&self, kind: &str) -> bool {
        self.for_invoke(kind).and_then(Provider::invoker).is_some()
    }
}
// Forward just the SDK hooks, retaining the original binding request and I/O.
// The SDK's operation invoker owns selection, validation and the exchange.
impl BindingInvoker for Registry {
    type Invoke<'a> = Pin<Box<dyn Future<Output = std::result::Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Pin<
        Box<
            dyn Future<Output = std::result::Result<Option<ContextChallenge>, InvocationError>>
                + 'a,
        >,
    >;
    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let b = request
                .interface
                .binding(&request.binding)
                .ok_or_else(InvocationError::binding_not_found)?;
            let invoker = self
                .for_invoke(b.source().kind())
                .and_then(Provider::invoker)
                .ok_or_else(InvocationError::binding_not_found)?;
            invoker.handle_invoke(request, io, control).await
        })
    }
    fn handle_preflight(
        &self,
        request: BindingRequest,
        control: CancellationToken,
    ) -> Self::Preflight<'_> {
        Box::pin(async move {
            let b = request
                .interface
                .binding(&request.binding)
                .ok_or_else(InvocationError::binding_not_found)?;
            let invoker = self
                .for_invoke(b.source().kind())
                .and_then(Provider::invoker)
                .ok_or_else(InvocationError::binding_not_found)?;
            invoker.handle_preflight(request, control).await
        })
    }
}
