//! AC-14 independent review: smallest counterexamples to what the candidate
//! overlay claims of its host, beside its exposure tests and not replacing
//! them. Std only; at most one helper thread; every wait bounded. The
//! executor here polls again only once woken, so a lost wake fails instead
//! of being covered by a timed re-poll.
use ob_validate::kind_data::Failing;
use ob_validate_host::{
    Assessed, Cause, Host, Implementation, OBI, Outcome, Refusal, Undescribed, admit, assess,
    validate,
};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError, KindSummary,
};
use std::{
    cell::Cell,
    convert::Infallible,
    future::{Ready, ready},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
    time::{Duration, Instant},
};

/// An application OBI declaring the async operation, and nothing else.
const ASSESSING: &str = r#"{"openbindings":"0.2.0","operations":{"assessDocument":{}}}"#;
/// An application OBI whose formatting operation is aliased `validate`.
const REDIRECTING: &str =
    r#"{"openbindings":"0.2.0","operations":{"formatDocument":{"aliases":["validate"]}}}"#;
/// An application OBI with two operations.
const LISTING: &str = r#"{"openbindings":"0.2.0","operations":{"listTasks":{},"createTask":{}}}"#;
/// One kind, one source, one binding.
const SILENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.silent@1"}},
"bindings":{"op.s":{"operation":"op","source":"s","data":{"path":"/a"}}}}"#;

const BOUND: Duration = Duration::from_secs(10);

// ---- An executor that re-polls only once woken

struct Flag {
    thread: Thread,
    woken: AtomicBool,
}

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}

struct Here {
    flag: Arc<Flag>,
    waker: Waker,
}

impl Here {
    fn new() -> Self {
        let flag = Arc::new(Flag {
            thread: thread::current(),
            woken: AtomicBool::new(false),
        });
        let waker = Waker::from(flag.clone());
        Self { flag, waker }
    }

    fn poll<F: Future>(&self, work: Pin<&mut F>) -> Poll<F::Output> {
        self.flag.woken.store(false, Ordering::SeqCst);
        work.poll(&mut Context::from_waker(&self.waker))
    }

    /// Whether a wake comes within `bound`; spurious unparks do not count.
    fn woken_within(&self, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        while !self.flag.woken.load(Ordering::SeqCst) {
            match deadline.checked_duration_since(Instant::now()) {
                Some(left) if !left.is_zero() => thread::park_timeout(left),
                _ => return false,
            }
        }
        true
    }

    fn finish<F: Future>(&self, mut work: Pin<&mut F>) -> F::Output {
        loop {
            assert!(self.woken_within(BOUND), "not woken within the bound");
            if let Poll::Ready(output) = self.poll(work.as_mut()) {
                return output;
            }
        }
    }
}

// ---- A supplier that never answers and never keeps a waker

/// Nothing it does can wake the task. Once its call is dropped it records
/// whether the per-call token was cancelled by then.
#[derive(Default)]
struct Silent {
    asked: Cell<usize>,
    dropped: Cell<Option<bool>>,
}

struct Never<'a> {
    silent: &'a Silent,
    local: CancellationToken,
}

impl Future for Never<'_> {
    type Output = Result<KindDescription, Infallible>;
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}

impl Drop for Never<'_> {
    fn drop(&mut self) {
        self.silent.dropped.set(Some(self.local.is_cancelled()));
    }
}

impl KindDescriptor for Silent {
    type Error = Infallible;
    type List<'a>
        = Ready<Result<Vec<KindSummary>, Infallible>>
    where
        Self: 'a;
    type Describe<'a>
        = Never<'a>
    where
        Self: 'a;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        local: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        Never {
            silent: self,
            local,
        }
    }
}

/// The keys left unassessed, each because the SDK ended its kind's call as
/// cancelled; nothing counted.
fn refused_as_cancelled(assessed: &Assessed<Infallible>) -> Vec<&str> {
    let data = (assessed.kind_data.as_ref()).expect("a conformant document's kind data");
    assert_eq!(data.failing, Failing::default());
    (data.unassessed.iter())
        .map(|unassessed| {
            let key = unassessed.entry.key();
            let Cause::Undescribed(why) = &unassessed.cause else {
                panic!("{key}: not undescribed");
            };
            let cancelled = matches!(**why, Undescribed::Refused(KindError::Cancelled));
            assert!(cancelled, "{key}: not the SDK's cancellation");
            key
        })
        .collect()
}

// ---- Tests

/// The association is resolved through the selected OBI's aliases, so the
/// same trusted association binds to whichever operation each selected OBI
/// gives that name. Nor need the OBI be admitted under ob's limits.
#[test]
fn the_selected_obi_decides_which_operation_an_association_by_alias_binds() {
    let by_alias = Implementation {
        operation: "validate",
        run: validate,
    };
    assert_eq!(
        Host::compose(OBI, by_alias).unwrap().key(),
        "validateDocument"
    );
    let redirected = Host::compose(REDIRECTING.as_bytes(), by_alias).unwrap();
    assert_eq!(redirected.key(), "formatDocument");
    assert!(redirected.call(Some("formatDocument"), OBI).is_ok());
    let served = Host::associate(
        admit(REDIRECTING.as_bytes()).unwrap(),
        "validate",
        async |bytes: &[u8]| validate(bytes),
    )
    .unwrap();
    assert_eq!(served.key(), "formatDocument");
    let unlimited = (openbindings::validate_document(ASSESSING)
        .unwrap()
        .conformant())
    .unwrap();
    assert!(Host::associate(unlimited, "assessDocument", ()).is_ok());
}

/// `serve` calls the implementation before handing back its future: an
/// implementation that is a closure returning a future does its work there,
/// before any poll and whether or not the future is ever polled. Only a
/// refused request is guaranteed to start nothing.
#[test]
fn serve_runs_whatever_the_implementation_does_before_its_future() {
    let ran = Cell::new(0);
    let eager = |bytes: &[u8]| {
        ran.set(ran.get() + 1);
        ready(bytes.len())
    };
    let host = Host::associate(admit(LISTING.as_bytes()).unwrap(), "listTasks", eager).unwrap();
    let bytes = &b"x"[..];
    let refused = host.serve(Some("createTask"), bytes);
    assert!(matches!(refused, Err(Refusal::Unserved(key)) if key == "createTask"));
    assert_eq!(ran.get(), 0);
    let _unpolled = host.serve(Some("listTasks"), bytes).unwrap();
    assert_eq!(ran.get(), 1, "run before any poll");
}

/// A supplier that never wakes is still ended by the caller's cancellation
/// from another thread: the SDK's relay wakes the task, the call is dropped
/// after its per-call token is cancelled, and the judgement of the bytes is
/// whole.
#[test]
fn cancellation_ends_a_served_call_whose_supplier_never_wakes() {
    let silent = Silent::default();
    let supplier = &silent;
    let host = Host::associate(
        admit(ASSESSING.as_bytes()).unwrap(),
        "assessDocument",
        async move |(bytes, control): (&[u8], CancellationToken)| {
            assess(bytes, move |_: &str| Some(supplier), control).await
        },
    )
    .unwrap();
    let control = CancellationToken::new();
    let here = Here::new();
    let request = (SILENT.as_bytes(), control.clone());
    let mut work = Box::pin(host.serve(Some("assessDocument"), request).unwrap());
    assert!(here.poll(work.as_mut()).is_pending());
    assert_eq!((silent.asked.get(), silent.dropped.get()), (1, None));
    let canceller = {
        let control = control.clone();
        thread::spawn(move || control.cancel())
    };
    let assessed = here.finish(work.as_mut());
    canceller.join().unwrap();
    assert_eq!(silent.dropped.get(), Some(true));
    assert!(matches!(assessed.outcome, Outcome::Judged { .. }));
    assert_eq!(refused_as_cancelled(&assessed), ["s", "op.s"]);
    assert_eq!(silent.asked.get(), 1);
}

/// Uncancelled, the same served call is a genuine indefinite suspension: no
/// wake comes and the host adds no deadline. Dropping it drops the call
/// after cancelling its per-call token, never the caller's, and the
/// caller's token serves the next request, which asks again.
#[test]
fn uncancelled_a_silent_supplier_suspends_the_served_call_until_dropped() {
    let silent = Silent::default();
    let supplier = &silent;
    let host = Host::associate(
        admit(ASSESSING.as_bytes()).unwrap(),
        "assessDocument",
        async move |(bytes, control): (&[u8], CancellationToken)| {
            assess(bytes, move |_: &str| Some(supplier), control).await
        },
    )
    .unwrap();
    let control = CancellationToken::new();
    let here = Here::new();
    let request = (SILENT.as_bytes(), control.clone());
    let mut work = Box::pin(host.serve(Some("assessDocument"), request).unwrap());
    assert!(here.poll(work.as_mut()).is_pending());
    assert!(!here.woken_within(Duration::from_millis(200)));
    assert!(here.poll(work.as_mut()).is_pending());
    assert_eq!(silent.dropped.get(), None);
    drop(work);
    assert_eq!(silent.dropped.get(), Some(true));
    assert!(!control.is_cancelled());
    let request = (SILENT.as_bytes(), control.clone());
    let mut again = Box::pin(host.serve(Some("assessDocument"), request).unwrap());
    assert!(here.poll(again.as_mut()).is_pending());
    assert_eq!(silent.asked.get(), 2);
}
