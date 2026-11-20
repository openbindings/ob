//! Empty integration registry. All built-in implementations belong to the kinds seat.
use openbindings_invocation::{BindingInvoker, BindingRequest, InvocationError, ProviderIo};
use openbindings_kind_description::*;
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};
use std::future::Ready;

pub(crate) struct Registry;
pub(crate) enum Provider {}
pub(crate) fn registry() -> Registry {
    Registry
}
impl Registry {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        std::iter::empty()
    }
    pub(crate) fn get(&self, _kind: &str) -> Option<&Provider> {
        None
    }
}
impl Provider {
    pub(crate) fn kind(&self) -> &str {
        match *self {}
    }
    pub(crate) fn origin(&self) -> &str {
        match *self {}
    }
    pub(crate) fn descriptor(&self) -> &Self {
        self
    }
    pub(crate) fn puller(&self) -> Option<&Self> {
        None
    }
    #[allow(dead_code)] // Shared boundary used by service commands.
    pub(crate) fn invoker(&self) -> Option<&impl BindingInvoker> {
        None::<&Self>
    }
}
impl KindDescriptor for Provider {
    type Error = &'static str;
    type List<'a> = Ready<Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        match *self {}
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        match *self {}
    }
}
impl SourceChecker for Provider {
    type Error = &'static str;
    type Check<'a> = Ready<Result<CheckedSource, CheckFailure<Self::Error>>>;
    fn handle_check_source(&self, _: CheckSourceRequest, _: CancellationToken) -> Self::Check<'_> {
        match *self {}
    }
}
impl SourcePuller for Provider {
    type Error = &'static str;
    type Pull<'a> = Ready<Result<PullResult, PullFailure<Self::Error>>>;
    fn handle_pull_source(&self, _: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        match *self {}
    }
}

impl BindingInvoker for Provider {
    type Invoke<'a> = Ready<Result<(), InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_invoke<'a>(
        &'a self,
        _: BindingRequest,
        _: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'a> {
        match *self {}
    }
    fn handle_preflight<'a>(
        &'a self,
        _: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        match *self {}
    }
}
