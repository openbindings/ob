//! Concrete enum dispatch for SDK role traits with borrowing associated
//! futures. The stand-in has one real variant and a test-only local kind.
use crate::install::bridge::{Delegate, Task};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, InvocationError,
    ProviderIo,
};
use openbindings_kind_description::{
    CheckFailure, CheckSourceRequest, CheckedSource, DescribeKindRequest, KindDescription,
    KindDescriptor, KindSummary, SourceChecker,
};
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};

#[derive(Clone)]
pub(crate) enum Roles {
    Delegate(Delegate),
    #[cfg(test)]
    Local(crate::install_fake::Local),
}
macro_rules! forward {
    ($self:expr, $method:ident($($arg:expr),*)) => {{
        match $self {
            Self::Delegate(adapter) => adapter.$method($($arg),*),
            #[cfg(test)]
            Self::Local(adapter) => Box::pin(adapter.$method($($arg),*)),
        }
    }};
}
impl KindDescriptor for Roles {
    type Error = InvocationError;
    type List<'a> = Task<'a, Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Task<'a, Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, c: CancellationToken) -> Self::List<'_> {
        forward!(self, handle_list_kinds(c))
    }
    fn handle_describe_kind(
        &self,
        r: DescribeKindRequest,
        c: CancellationToken,
    ) -> Self::Describe<'_> {
        forward!(self, handle_describe_kind(r, c))
    }
}
impl SourceChecker for Roles {
    type Error = InvocationError;
    type Check<'a> = Task<'a, Result<CheckedSource, CheckFailure<Self::Error>>>;
    fn handle_check_source(&self, r: CheckSourceRequest, c: CancellationToken) -> Self::Check<'_> {
        forward!(self, handle_check_source(r, c))
    }
}
impl SourcePuller for Roles {
    type Error = InvocationError;
    type Pull<'a> = Task<'a, Result<PullResult, PullFailure<Self::Error>>>;
    fn handle_pull_source(&self, r: PullRequest, c: CancellationToken) -> Self::Pull<'_> {
        forward!(self, handle_pull_source(r, c))
    }
}
impl BindingInvoker for Roles {
    type Invoke<'a> = Task<'a, Result<(), InvocationError>>;
    type Preflight<'a> = Task<'a, Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_invoke<'a>(
        &'a self,
        r: BindingRequest,
        io: ProviderIo,
        c: CancellationToken,
    ) -> Self::Invoke<'a> {
        forward!(self, handle_invoke(r, io, c))
    }
    fn handle_preflight<'a>(
        &'a self,
        r: BindingRequest,
        c: CancellationToken,
    ) -> Self::Preflight<'a> {
        forward!(self, handle_preflight(r, c))
    }
}
