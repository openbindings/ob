//! Seat-local boundary. Production kind implementations are supplied by the
//! kinds seat at integration. No runtime switch can enable the test provider.
use openbindings_invocation as inv;
use openbindings_kind_description as kd;
use openbindings_source_pull as pull;
use std::future::Ready;

#[cfg(test)]
#[path = "../../tests/support/fake_kind.rs"]
mod fake;

#[cfg(test)]
type Descriptor = fake::FakeKind;
#[cfg(not(test))]
type Descriptor = Unavailable;

pub(crate) struct Registry(Vec<Provider>);
pub(crate) struct Provider {
    kind: &'static str,
    descriptor: Descriptor,
}
pub(crate) enum Unavailable {}

pub(crate) fn registry() -> Registry {
    #[cfg(test)]
    {
        Registry(fake::providers())
    }
    #[cfg(not(test))]
    {
        Registry(Vec::new())
    }
}

impl Registry {
    pub(crate) fn get(&self, kind: &str) -> Option<&Provider> {
        self.iter().find(|p| p.kind() == kind)
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.0.iter()
    }
}

impl Provider {
    pub(crate) fn kind(&self) -> &str {
        self.kind
    }
    #[allow(dead_code)] // Used by the other seats at the same boundary.
    pub(crate) fn origin(&self) -> &str {
        "built-in"
    }
    pub(crate) fn descriptor(&self) -> &impl kd::KindDescriptor {
        &self.descriptor
    }
    #[allow(dead_code)]
    pub(crate) fn puller(&self) -> Option<&impl pull::SourcePuller> {
        None::<&Unavailable>
    }
    #[allow(dead_code)]
    pub(crate) fn invoker(&self) -> Option<&impl inv::BindingInvoker> {
        None::<&Unavailable>
    }
}

// These methods have no possible receiver. Naming a concrete type lets the
// boundary expose the SDK's GAT-based roles without introducing new traits.
impl kd::KindDescriptor for Unavailable {
    type Error = std::convert::Infallible;
    type List<'a> = Ready<Result<Vec<kd::KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<kd::KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: kd::CancellationToken) -> Self::List<'_> {
        match *self {}
    }
    fn handle_describe_kind(
        &self,
        _: kd::DescribeKindRequest,
        _: kd::CancellationToken,
    ) -> Self::Describe<'_> {
        match *self {}
    }
}
impl pull::SourcePuller for Unavailable {
    type Error = std::convert::Infallible;
    type Pull<'a> = Ready<Result<pull::PullResult, pull::PullFailure<Self::Error>>>;
    fn handle_pull_source(
        &self,
        _: pull::PullRequest,
        _: pull::CancellationToken,
    ) -> Self::Pull<'_> {
        match *self {}
    }
}
impl inv::BindingInvoker for Unavailable {
    type Invoke<'a> = Ready<Result<(), inv::InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<inv::ContextChallenge>, inv::InvocationError>>;
    fn handle_invoke(
        &self,
        _: inv::BindingRequest,
        _: inv::ProviderIo,
        _: inv::CancellationToken,
    ) -> Self::Invoke<'_> {
        match *self {}
    }
    fn handle_preflight(
        &self,
        _: inv::BindingRequest,
        _: inv::CancellationToken,
    ) -> Self::Preflight<'_> {
        match *self {}
    }
}
