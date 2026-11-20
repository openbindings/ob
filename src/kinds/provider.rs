use openbindings_context::ContextChallenge;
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
type Call<A, T> = Box<dyn Fn(A, CancellationToken) -> Job<T>>;
type Result<T> = io::Result<T>;
type Check = std::result::Result<CheckedSource, CheckFailure<io::Error>>;
type Pull = std::result::Result<PullResult, PullFailure<io::Error>>;
type Invoke<T> = std::result::Result<T, InvocationError>;

type InvokeCall = Call<(BindingRequest, ProviderIo), Invoke<()>>;

pub struct Provider {
    kind: String,
    origin: String,
    list: Call<(), Result<Vec<KindSummary>>>,
    describe: Call<DescribeKindRequest, Result<KindDescription>>,
    check: Option<Call<CheckSourceRequest, Check>>,
    pull: Option<(i64, Call<PullRequest, Pull>)>,
    invoke: Option<(i64, InvokeCall)>,
    preflight: Option<Call<BindingRequest, Invoke<Option<ContextChallenge>>>>,
}

impl Provider {
    pub fn new<D>(kind: &str, origin: &str, descriptor: Rc<D>) -> Self
    where
        D: KindDescriptor<Error = io::Error> + 'static,
    {
        let list = descriptor.clone();
        let describe = descriptor;
        Self {
            kind: kind.into(),
            origin: origin.into(),
            list: Box::new(move |(), control| {
                let d = list.clone();
                Box::pin(async move { d.handle_list_kinds(control).await })
            }),
            describe: Box::new(move |req, control| {
                let d = describe.clone();
                Box::pin(async move { d.handle_describe_kind(req, control).await })
            }),
            check: None,
            pull: None,
            invoke: None,
            preflight: None,
        }
    }

    #[must_use]
    pub fn with_checker<C: SourceChecker<Error = io::Error> + 'static>(
        mut self,
        checker: Rc<C>,
    ) -> Self {
        self.check = Some(Box::new(move |request, control| {
            let checker = checker.clone();
            Box::pin(async move { checker.handle_check_source(request, control).await })
        }));
        self
    }

    #[must_use]
    pub fn with_puller<P: SourcePuller<Error = io::Error> + 'static>(
        mut self,
        p: Rc<P>,
        preference: i64,
    ) -> Self {
        self.pull = Some((
            preference,
            Box::new(move |req, control| {
                let p = p.clone();
                Box::pin(async move { p.handle_pull_source(req, control).await })
            }),
        ));
        self
    }

    #[must_use]
    pub fn with_invoker<I: BindingInvoker + 'static>(mut self, i: Rc<I>, preference: i64) -> Self {
        let advisory = i.clone();
        self.preflight = Some(Box::new(move |req, control| {
            let i = advisory.clone();
            Box::pin(async move { i.handle_preflight(req, control).await })
        }));
        self.invoke = Some((
            preference,
            Box::new(move |(req, io), control| {
                let i = i.clone();
                Box::pin(async move { i.handle_invoke(req, io, control).await })
            }),
        ));
        self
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
    pub(super) fn pull_preference(&self) -> Option<i64> {
        self.pull.as_ref().map(|p| p.0)
    }
    pub(super) fn invoke_preference(&self) -> Option<i64> {
        self.invoke.as_ref().map(|p| p.0)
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
