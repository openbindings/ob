use openbindings_context::ContextChallenge;
use openbindings_internal_json::decimal::Decimal;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, InvocationError, InvocationSupport, ProviderIo,
};
use openbindings_kind_description::{
    CancellationToken, CheckFailure, CheckSourceRequest, CheckedSource, DescribeKindRequest,
    KindDescription, KindDescriptor, KindSummary, SourceChecker,
};
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};
use std::{future::Future, io, pin::Pin, rc::Rc};

// SDK roles have borrowed associated futures and cannot be made into trait
// objects. Erase only the callables internally. The public boundary uses the
// SDK traits, including their checked blanket extensions, for every provider.
type Job<T> = Pin<Box<dyn Future<Output = T>>>;
type Call<A, T> = Rc<dyn Fn(A, CancellationToken) -> Job<T>>;
type Result<T> = io::Result<T>;
type Check = std::result::Result<CheckedSource, CheckFailure<io::Error>>;
type Pull = std::result::Result<PullResult, PullFailure<io::Error>>;
type Invoke<T> = std::result::Result<T, InvocationError>;

type InvokeCall = Call<(BindingRequest, ProviderIo), Invoke<()>>;

#[derive(Clone)]
pub struct Provider {
    kind: String,
    origin: String,
    advertised: Option<KindSummary>,
    list: Call<(), Result<Vec<KindSummary>>>,
    describe: Call<DescribeKindRequest, Result<KindDescription>>,
    check: Option<Call<CheckSourceRequest, Check>>,
    pull: Option<(Decimal, Call<PullRequest, Pull>)>,
    invoke: Option<(Decimal, InvokeCall)>,
    preflight: Option<Call<BindingRequest, Invoke<Option<ContextChallenge>>>>,
}

pub trait ProviderError {
    fn into_io(self) -> io::Error;
}
impl ProviderError for io::Error {
    fn into_io(self) -> io::Error {
        self
    }
}
impl ProviderError for InvocationError {
    fn into_io(self) -> io::Error {
        io::Error::other(self.to_string())
    }
}
impl Provider {
    pub fn new<D>(kind: &str, origin: &str, descriptor: Rc<D>) -> Self
    where
        D: KindDescriptor + 'static,
        D::Error: ProviderError,
    {
        let list = descriptor.clone();
        let describe = descriptor;
        Self {
            kind: kind.into(),
            origin: origin.into(),
            advertised: None,
            list: Rc::new(move |(), control| {
                let d = list.clone();
                Box::pin(async move {
                    d.handle_list_kinds(control)
                        .await
                        .map_err(ProviderError::into_io)
                })
            }),
            describe: Rc::new(move |req, control| {
                let d = describe.clone();
                Box::pin(async move {
                    d.handle_describe_kind(req, control)
                        .await
                        .map_err(ProviderError::into_io)
                })
            }),
            check: None,
            pull: None,
            invoke: None,
            preflight: None,
        }
    }

    #[must_use]
    pub fn with_checker<C: SourceChecker + 'static>(mut self, checker: Rc<C>) -> Self
    where
        C::Error: ProviderError,
    {
        self.check = Some(Rc::new(move |request, control| {
            let checker = checker.clone();
            Box::pin(async move {
                checker
                    .handle_check_source(request, control)
                    .await
                    .map_err(|e| e.map_error(ProviderError::into_io))
            })
        }));
        self
    }

    #[must_use]
    pub fn with_puller<P: SourcePuller + 'static>(self, p: Rc<P>, preference: i64) -> Self
    where
        P::Error: ProviderError,
    {
        self.with_pull_rank(p, Decimal::parse(&preference.to_string()))
    }
    pub fn with_pull_rank<P: SourcePuller + 'static>(
        mut self,
        p: Rc<P>,
        preference: Decimal,
    ) -> Self
    where
        P::Error: ProviderError,
    {
        self.pull = Some((
            preference,
            Rc::new(move |req, control| {
                let p = p.clone();
                Box::pin(async move {
                    p.handle_pull_source(req, control)
                        .await
                        .map_err(|e| e.map_error(ProviderError::into_io))
                })
            }),
        ));
        self
    }

    #[must_use]
    pub fn with_invoker<I: BindingInvoker + 'static>(self, i: Rc<I>, preference: i64) -> Self {
        self.with_invoke_rank(i, Decimal::parse(&preference.to_string()))
    }
    pub fn with_invoke_rank<I: BindingInvoker + 'static>(
        mut self,
        i: Rc<I>,
        preference: Decimal,
    ) -> Self {
        let advisory = i.clone();
        self.preflight = Some(Rc::new(move |req, control| {
            let i = advisory.clone();
            Box::pin(async move { i.handle_preflight(req, control).await })
        }));
        self.invoke = Some((
            preference,
            Rc::new(move |(req, io), control| {
                let i = i.clone();
                Box::pin(async move { i.handle_invoke(req, io, control).await })
            }),
        ));
        self
    }

    pub fn advertised(mut self, summary: KindSummary) -> Self {
        self.advertised = Some(summary);
        self
    }
    pub fn summary(&self) -> Option<&KindSummary> {
        self.advertised.as_ref()
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn origin(&self) -> &str {
        &self.origin
    }
    pub fn descriptor(
        &self,
    ) -> &(impl KindDescriptor<Error = io::Error> + SourceChecker<Error = io::Error>) {
        self
    }
    pub fn puller(&self) -> Option<&impl SourcePuller<Error = io::Error>> {
        self.pull.as_ref().map(|_| self)
    }
    pub fn invoker(&self) -> Option<&(impl BindingInvoker + InvocationSupport)> {
        self.invoke.as_ref().map(|_| self)
    }
    pub(super) fn pull_preference(&self) -> Option<&Decimal> {
        self.pull.as_ref().map(|p| &p.0)
    }
    pub(super) fn invoke_preference(&self) -> Option<&Decimal> {
        self.invoke.as_ref().map(|p| &p.0)
    }
}

impl KindDescriptor for Provider {
    type Error = io::Error;
    type List<'a> = Job<Result<Vec<KindSummary>>>;
    type Describe<'a> = Job<Result<KindDescription>>;
    fn handle_list_kinds(&self, c: CancellationToken) -> Self::List<'_> {
        (self.list)((), c)
    }
    fn handle_describe_kind(
        &self,
        r: DescribeKindRequest,
        c: CancellationToken,
    ) -> Self::Describe<'_> {
        (self.describe)(r, c)
    }
}
impl SourceChecker for Provider {
    type Error = io::Error;
    type Check<'a> = Job<Check>;
    fn handle_check_source(&self, r: CheckSourceRequest, c: CancellationToken) -> Self::Check<'_> {
        match &self.check {
            Some(check) => check(r, c),
            None => Box::pin(async {
                Err(CheckFailure::Operational(io::Error::other(
                    "provider does not check sources",
                )))
            }),
        }
    }
}
impl SourcePuller for Provider {
    type Error = io::Error;
    type Pull<'a> = Job<Pull>;
    fn handle_pull_source(&self, r: PullRequest, c: CancellationToken) -> Self::Pull<'_> {
        match &self.pull {
            Some((_, pull)) => pull(r, c),
            None => Box::pin(async {
                Err(PullFailure::Operational(io::Error::other(
                    "provider does not pull",
                )))
            }),
        }
    }
}
impl BindingInvoker for Provider {
    type Invoke<'a> = Job<Invoke<()>>;
    type Preflight<'a> = Job<Invoke<Option<ContextChallenge>>>;
    fn handle_invoke(
        &self,
        r: BindingRequest,
        io: ProviderIo,
        c: CancellationToken,
    ) -> Self::Invoke<'_> {
        match &self.invoke {
            Some((_, invoke)) => invoke((r, io), c),
            None => Box::pin(async { Err(InvocationError::refused()) }),
        }
    }
    fn handle_preflight(&self, r: BindingRequest, c: CancellationToken) -> Self::Preflight<'_> {
        match &self.preflight {
            Some(preflight) => preflight(r, c),
            None => Box::pin(async { Err(InvocationError::refused()) }),
        }
    }
}
impl InvocationSupport for Provider {
    fn can_invoke(&self, kind: &str) -> bool {
        self.kind == kind && self.invoke.is_some()
    }
}
