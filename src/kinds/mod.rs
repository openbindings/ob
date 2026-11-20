//! Empty integration stand-in. The kinds seat supplies the production registry.
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, InvocationError,
    ProviderIo,
};
use openbindings_kind_description::{
    DescribeKindRequest, KindDescription, KindDescriptor, KindSummary,
};
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};
use std::future::Ready;

pub(crate) type Provider = Empty;

pub(crate) struct Registry(Vec<Provider>);
pub(crate) fn registry() -> Registry {
    Registry(Vec::new())
}
impl Registry {
    pub(crate) fn get(&self, kind: &str) -> Option<&Provider> {
        self.iter().find(|p| p.kind() == kind)
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.0.iter()
    }
}

#[allow(dead_code)]
pub(crate) enum Origin<'a> {
    BuiltIn,
    Delegate(&'a str),
}
pub(crate) enum Empty {}
impl Empty {
    pub(crate) fn kind(&self) -> &str {
        match *self {}
    }
    pub(crate) fn origin(&self) -> Origin<'_> {
        match *self {}
    }
    pub(crate) fn descriptor(&self) -> &impl KindDescriptor<Error = ()> {
        self
    }
    #[allow(dead_code)]
    pub(crate) fn puller(&self) -> Option<&impl SourcePuller<Error = ()>> {
        None::<&Self>
    }
    pub(crate) fn invoker(&self) -> Option<&impl BindingInvoker> {
        None::<&Self>
    }
}
impl KindDescriptor for Empty {
    type Error = ();
    type List<'a> = Ready<Result<Vec<KindSummary>, ()>>;
    type Describe<'a> = Ready<Result<KindDescription, ()>>;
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
impl SourcePuller for Empty {
    type Error = ();
    type Pull<'a> = Ready<Result<PullResult, PullFailure<()>>>;
    fn handle_pull_source(&self, _: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        match *self {}
    }
}
impl BindingInvoker for Empty {
    type Invoke<'a> = Ready<Result<(), InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_invoke(
        &self,
        _: BindingRequest,
        _: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        match *self {}
    }
    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        match *self {}
    }
}
