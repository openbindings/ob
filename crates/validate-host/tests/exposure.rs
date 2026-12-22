//! AC-14 trial: a selected application's operation served by a real
//! asynchronous implementation. One host type dispatches by the association
//! trusted code makes to an OBI the application has already selected:
//! `assess` for the trial OBI's assessDocument (validate.obi.json is
//! unchanged and declares no such operation), and an unrelated
//! implementation for another application's operation. The Kind Descriptor
//! is supplied natively and answers from another thread: its call suspends
//! until the answer is handed over, and the handoff wakes it. Everything is
//! driven by a std-only executor on the test's thread, beside at most one
//! scoped helper thread, each bounded by [BOUND].
use ob_validate::kind_data::Failing;
use ob_validate_host::{
    Assessed, Cause, Host, KindData, OBI, Outcome, Refusal, Undescribed, admit, assess,
    failing_kind_data, validate,
};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError, KindSummary,
};
use std::{
    cell::Cell,
    convert::Infallible,
    future::{Ready, ready},
    pin::{Pin, pin},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};

/// The independent trial OBI: assessDocument, aliased assess and
/// assessKindData.
const TRIAL: &[u8] = include_bytes!("fixtures/assess.obi.json");
/// Another application's OBI, with aliases of its own.
const TASKS: &str = include_str!("../../../tests/fixtures/validate/tasks.obi.json");
const DRAFT: &str = include_str!("../../../tests/fixtures/validate/draft.obi.json");
const V03: &str = r#"{"openbindings":"0.3.0","operations":{}}"#;

const KIND: &str = "test.paths@1";

/// Two sources of one kind, so the kind is described once; under [STRICT]
/// two of its bindings fail, under [LENIENT] one.
const DOCUMENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.paths@1"},"t":{"kind":"test.paths@1"}},
"bindings":{"op.ok":{"operation":"op","source":"s","data":{"path":"/a"}},
"op.bad":{"operation":"op","source":"t","data":{"path":1}},
"op.bare":{"operation":"op","source":"s"}}}"#;

/// Every entry of [DOCUMENT], in document order.
const ALL: [&str; 5] = ["s", "t", "op.ok", "op.bad", "op.bare"];

const FIRST: &str = "test.first@1";
/// Two kinds, each with one source and one binding.
const TWO_KINDS: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"a":{"kind":"test.first@1"},"b":{"kind":"test.second@1"}},
"bindings":{"op.a":{"operation":"op","source":"a","data":{"path":"/a"}},
"op.b":{"operation":"op","source":"b","data":{"path":1}}}}"#;

const STRICT: &str = r#""bindingData":{"type":"object","properties":{"path":{"type":"string"}}}"#;
const LENIENT: &str = r#""bindingData":{"type":"object"}"#;

fn description(kind: &str, schemas: &str) -> String {
    format!(r#"{{"kind":"{kind}","description":"Test kind","supports":[],{schemas}}}"#)
}

fn parsed(text: String) -> KindDescription {
    KindDescription::from_json(JsonValue::parse(text).unwrap()).unwrap()
}

// ---- Supplied natively

/// A native Kind Descriptor whose answer comes from another thread. Asked,
/// its call suspends until `released` (the SDK's runtime-independent
/// one-shot signal, here the handoff's latch), then takes the description
/// handed over before the release. It never answers by itself.
struct Handed {
    released: CancellationToken,
    answers: mpsc::Receiver<String>,
    asked: Cell<usize>,
    answered: Cell<usize>,
}

/// The other side of a [Handed]'s handoff, which may cross threads.
struct Hand {
    released: CancellationToken,
    answers: mpsc::Sender<String>,
}

impl Hand {
    /// Hand over `kind`'s [STRICT] description, then wake the call waiting.
    fn over(&self, kind: &str) {
        self.answers.send(description(kind, STRICT)).unwrap();
        self.released.cancel();
    }
}

fn handoff() -> (Handed, Hand) {
    let released = CancellationToken::new();
    let (answers, received) = mpsc::channel();
    let handed = Handed {
        released: released.clone(),
        answers: received,
        asked: Cell::new(0),
        answered: Cell::new(0),
    };
    (handed, Hand { released, answers })
}

type Waiting<'a> = Pin<Box<dyn Future<Output = Result<KindDescription, Infallible>> + 'a>>;

impl KindDescriptor for Handed {
    type Error = Infallible;
    type List<'a> = Ready<Result<Vec<KindSummary>, Infallible>>;
    type Describe<'a> = Waiting<'a>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        Box::pin(async move {
            self.released.cancelled().await;
            let text = (self.answers.try_recv()).expect("handed over before the release");
            self.answered.set(self.answered.get() + 1);
            Ok(parsed(text))
        })
    }
}

/// Another native type, which answers when asked: binding data any object.
#[derive(Default)]
struct Objects {
    asked: Cell<usize>,
}

impl KindDescriptor for Objects {
    type Error = Infallible;
    type List<'a> = Ready<Result<Vec<KindSummary>, Infallible>>;
    type Describe<'a> = Ready<Result<KindDescription, Infallible>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        let kind = request.kind().as_str().unwrap().into_owned();
        ready(Ok(parsed(description(&kind, LENIENT))))
    }
}

// ---- The embedder's executor, bounded

/// How long anything here waits before the test fails instead.
const BOUND: Duration = Duration::from_secs(10);

/// Unparks the executor's thread, counting wakes.
struct Unpark {
    thread: thread::Thread,
    woken: AtomicUsize,
}

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.woken.fetch_add(1, Ordering::SeqCst);
        self.thread.unpark();
    }
}

/// What driving a future gave: its output, how often it suspended, and how
/// often its waker was woken.
struct Driven<T> {
    output: T,
    suspended: usize,
    woken: usize,
}

/// std's thread parking, and no runtime. Each suspension is told to
/// `pending`, if given; past [BOUND] it fails rather than park for ever.
fn drive<F: Future>(work: F, pending: Option<&mpsc::Sender<()>>) -> Driven<F::Output> {
    let unpark = Arc::new(Unpark {
        thread: thread::current(),
        woken: AtomicUsize::new(0),
    });
    let waker = Waker::from(unpark.clone());
    let mut task = Context::from_waker(&waker);
    let mut work = pin!(work);
    let deadline = Instant::now() + BOUND;
    let mut suspended = 0;
    loop {
        if let Poll::Ready(output) = work.as_mut().poll(&mut task) {
            let woken = unpark.woken.load(Ordering::SeqCst);
            return Driven {
                output,
                suspended,
                woken,
            };
        }
        suspended += 1;
        if let Some(pending) = pending {
            // The helper stops listening once it has acted.
            let _ = pending.send(());
        }
        let left =
            (deadline.checked_duration_since(Instant::now())).expect("woken within the bound");
        thread::park_timeout(left);
    }
}

/// Work that completes without suspending.
fn now<F: Future>(work: F) -> F::Output {
    let driven = drive(work, None);
    assert_eq!(driven.suspended, 0, "completes when first polled");
    driven.output
}

/// `work` driven here while a scoped helper thread, once the work has
/// suspended, does `then`: hands an answer over, or cancels. The helper is
/// joined before this returns, and fails if the work never suspends.
fn meanwhile<F: Future>(work: F, then: impl FnOnce() + Send) -> Driven<F::Output> {
    let (pending, suspended) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            (suspended.recv_timeout(BOUND)).expect("the work suspends, waiting for the handoff");
            then();
        });
        let driven = drive(work, Some(&pending));
        drop(pending);
        driven
    })
}

// ---- The trial operation's implementation, as the embedder writes it

/// The request the trial operation's implementation takes.
type Request<'b> = (&'b [u8], CancellationToken);

/// `assess`, each kind described by the implementation `supplied` names.
/// The host knows nothing of it.
fn assessing<'d, D: KindDescriptor + 'd>(
    supplied: impl Fn(&str) -> Option<&'d D>,
) -> impl for<'b> AsyncFn(Request<'b>) -> Assessed<D::Error> {
    async move |request: Request<'_>| {
        let (bytes, control) = request;
        assess(bytes, &supplied, control).await
    }
}

/// The trial OBI, selected and admitted once, with `run` associated with
/// its assessDocument.
fn trial<R>(run: R) -> Host<R> {
    Host::associate(admit(TRIAL).unwrap(), "assessDocument", run).unwrap()
}

// ---- Comparing results

/// Everything of an outcome a caller reads, to compare two.
fn summary(outcome: &Outcome) -> Vec<String> {
    let (validation, external, failing_examples) = match outcome {
        Outcome::Unsupported(refusal) => {
            return vec![format!("unsupported {}", refusal.declared())];
        }
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => (validation, external, failing_examples),
    };
    let report = validation.report();
    let mut lines = vec![format!(
        "{:?} {} {}",
        report.conclusion,
        report.findings_truncated,
        report.findings.len()
    )];
    lines.extend((report.evidence.iter()).map(|(rule, e)| format!("{rule} {e:?}")));
    lines.extend(report.findings.iter().map(|f| {
        let at = f.location.as_ref().map(|at| at.byte_offset);
        format!(
            "{} {:?} {} {at:?} {:?} {:?} {}",
            f.rule, f.status, f.code, f.keyword, f.details, f.message
        )
    }));
    match external {
        None => {}
        Some(Err(refusal)) => lines.push(format!("unknown {}", refusal.code)),
        Some(Ok(externals)) => {
            lines.push(format!("incomplete {}", externals.incomplete));
            lines.extend(externals.schemas.iter().map(|s| s.resource.clone()));
        }
    }
    lines.extend(failing_examples.iter().flatten().map(|f| format!("{f:?}")));
    lines
}

/// The consumer stopped, once cancelled, before judging the entry.
const SKIPPED: &str = "skipped once cancelled";
/// The SDK's checked call ended with the caller's cancellation.
const SDK_CANCELLED: &str = "refused: cancelled";
const UNSUPPLIED: &str = "unsupplied";

/// The count, and each key left unassessed in document order with its cause.
fn tally<E>(data: &KindData<E>) -> (Failing, Vec<(&str, &'static str)>) {
    let causes = (data.unassessed.iter())
        .map(|unassessed| {
            let cause = match &unassessed.cause {
                Cause::Cancelled => SKIPPED,
                Cause::Undescribed(why) => match &**why {
                    Undescribed::Unsupplied => UNSUPPLIED,
                    Undescribed::Refused(KindError::Cancelled) => SDK_CANCELLED,
                    _ => "otherwise undescribed",
                },
                Cause::Undecided(_) => "undecided",
            };
            (unassessed.entry.key(), cause)
        })
        .collect();
    (data.failing, causes)
}

fn kinds<E>(assessed: &Assessed<E>) -> &KindData<E> {
    (assessed.kind_data.as_ref()).expect("a conformant document's kind data")
}

fn conformant(text: &str) -> ConformantDocument {
    admit(text.as_bytes()).unwrap()
}

// ---- Tests

/// validate.obi.json authorizes no assessment, by key or alias, and the
/// trial OBI no validateDocument. validateDocument served by the same host
/// type as an `AsyncFn` answers as the fn-pointer host, with no kind data.
#[test]
fn validate_document_is_unchanged_and_the_trial_obi_alone_declares_assessment() {
    let objects = Objects::default();
    let run = assessing(|_| Some(&objects));
    for name in ["assessDocument", "assess", "assessKindData"] {
        let refused = Host::associate(admit(OBI).unwrap(), name, &run).err();
        assert_eq!(refused, Some(Refusal::Undeclared(name)));
    }
    let refused = Host::associate(admit(TRIAL).unwrap(), "validateDocument", validate).err();
    assert_eq!(refused, Some(Refusal::Undeclared("validateDocument")));
    let selected = Host::selected().unwrap();
    let served = Host::associate(admit(OBI).unwrap(), "validate", async |bytes: &[u8]| {
        validate(bytes)
    })
    .unwrap();
    assert_eq!(served.key(), "validateDocument");
    for text in [DOCUMENT, TASKS, DRAFT, V03] {
        let bytes = text.as_bytes();
        let called = selected.call(Some("validateDocument"), bytes).unwrap();
        let awaited = now(served.serve(Some("validateDocument"), bytes).unwrap());
        assert_eq!(summary(&awaited), summary(&called));
    }
    assert_eq!(objects.asked.get(), 0);
}

/// Served, called directly, and counted on its own, the trial operation
/// gives the same values; each request is its own call. Substituted by a
/// supplier that answers from another thread, the count follows, and the
/// call really suspends and is woken by the handoff.
#[test]
fn the_selected_operation_answers_as_the_direct_call_and_follows_its_supplier() {
    let bytes = DOCUMENT.as_bytes();
    let objects = Objects::default();
    let lenient = |kind: &str| (kind == KIND).then_some(&objects);
    let host = trial(assessing(lenient));
    assert_eq!(host.key(), "assessDocument");
    let served = now(host
        .serve(Some("assess"), (bytes, CancellationToken::new()))
        .unwrap());
    let direct = now(assess(bytes, lenient, CancellationToken::new()));
    let document = conformant(DOCUMENT);
    let on_its_own = now(failing_kind_data(
        &document,
        lenient,
        CancellationToken::new(),
    ));
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(tally(kinds(&served)), (one, vec![]));
    assert_eq!(tally(kinds(&served)), tally(kinds(&direct)));
    assert_eq!(tally(kinds(&served)), tally(&on_its_own));
    assert_eq!(summary(&served.outcome), summary(&direct.outcome));
    assert_eq!(summary(&served.outcome), summary(&validate(bytes)));
    assert_eq!(objects.asked.get(), 3);
    // Nothing is kept or replayed: a second request asks again.
    let again = now(host
        .serve(Some("assessKindData"), (bytes, CancellationToken::new()))
        .unwrap());
    assert_eq!(tally(kinds(&again)), tally(kinds(&served)));
    assert_eq!(objects.asked.get(), 4);

    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    let (handed, hand) = handoff();
    let substituted = trial(assessing(|kind| (kind == KIND).then_some(&handed)));
    let served = meanwhile(
        (substituted.serve(Some("assessDocument"), (bytes, CancellationToken::new()))).unwrap(),
        move || hand.over(KIND),
    );
    assert!(served.suspended >= 1 && served.woken >= 1);
    assert_eq!(tally(kinds(&served.output)), (two, vec![]));
    assert_eq!((handed.asked.get(), handed.answered.get()), (1, 1));
    assert_eq!(
        objects.asked.get(),
        4,
        "the supplier not named is not asked"
    );
    // The direct call, through its own handoff, says the same.
    let (handed, hand) = handoff();
    let direct = meanwhile(
        assess(
            bytes,
            |kind| (kind == KIND).then_some(&handed),
            CancellationToken::new(),
        ),
        move || hand.over(KIND),
    );
    assert!(direct.suspended >= 1 && direct.woken >= 1);
    assert_eq!(tally(kinds(&direct.output)), tally(kinds(&served.output)));
    assert_eq!(
        summary(&direct.output.outcome),
        summary(&served.output.outcome)
    );
}

/// The same host type, for another application's OBI and an implementation
/// unrelated to validation: missing, unknown and unserved names, and an
/// undeclared association, are refused before anything is called; served
/// by alias and by key, the request reaches it as given, and what is handed
/// over comes back exactly.
#[test]
fn another_application_is_served_alike_and_refused_before_anything_runs() {
    let released = CancellationToken::new();
    let (answers, received) = mpsc::channel::<String>();
    let entered = Cell::new(0);
    let listing = async |bytes: &[u8]| {
        entered.set(entered.get() + 1);
        released.cancelled().await;
        (bytes.as_ptr(), bytes.len(), received.try_recv().unwrap())
    };
    let refused = Host::associate(admit(TASKS.as_bytes()).unwrap(), "validateDocument", ()).err();
    assert_eq!(refused, Some(Refusal::Undeclared("validateDocument")));
    let host = Host::associate(
        admit(TASKS.as_bytes()).unwrap(),
        "acme.tasks.listTasks",
        listing,
    )
    .unwrap();
    assert_eq!(host.key(), "listTasks");
    // Bytes listTasks's input schema refuses: the host applies none.
    let bytes = &br#"{"unexpected":true}"#[..];
    let refused = |name| host.serve(name, bytes).err();
    assert_eq!(refused(None), Some(Refusal::Missing));
    assert_eq!(refused(Some("")), Some(Refusal::Missing));
    for unknown in ["validateDocument", "assessDocument", "listtasks"] {
        assert_eq!(
            refused(Some(unknown)),
            Some(Refusal::Unknown(unknown.into()))
        );
    }
    for (unserved, key) in [
        ("createTask", "createTask"),
        ("acme.tasks.createTask", "createTask"),
        ("notifications.send", "notifications.send"),
    ] {
        assert_eq!(refused(Some(unserved)), Some(Refusal::Unserved(key.into())));
    }
    assert_eq!(entered.get(), 0);

    let exact = r#"["t_1",9007199254740993]"#;
    let (more, release) = (answers.clone(), released.clone());
    let driven = meanwhile(
        host.serve(Some("acme.tasks.listTasks"), bytes).unwrap(),
        move || {
            answers.send(exact.into()).unwrap();
            release.cancel();
        },
    );
    assert!(driven.suspended >= 1 && driven.woken >= 1);
    let (at, len, handed) = driven.output;
    assert!(std::ptr::eq(at, bytes.as_ptr()), "the request as given");
    assert_eq!((len, handed.as_str()), (bytes.len(), exact));
    // By key, once the latch is released: an explicit second call.
    more.send(String::new()).unwrap();
    let (_, _, handed) = now(host.serve(Some("listTasks"), bytes).unwrap());
    assert_eq!((handed, entered.get()), (String::new(), 2));

    // The generic dispatch names no operation of any application.
    let source = include_str!("../src/lib.rs");
    let generic = source.split("impl<R> Host<R> {").nth(1).unwrap();
    for line in generic
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
    {
        assert!(!line.contains('"'), "{line}");
    }
}

/// Cancelled before the work, or dropped unpolled: no kind is asked, every
/// entry says so, and the judgement of the bytes is whole.
#[test]
fn cancelled_before_the_work_nothing_is_asked() {
    let (handed, _hand) = handoff();
    let host = trial(assessing(|_| Some(&handed)));
    let bytes = DOCUMENT.as_bytes();
    drop(
        host.serve(Some("assess"), (bytes, CancellationToken::new()))
            .unwrap(),
    );
    assert_eq!(handed.asked.get(), 0);
    let control = CancellationToken::new();
    control.cancel();
    let served = now(host
        .serve(Some("assess"), (bytes, control.clone()))
        .unwrap());
    let direct = now(assess(bytes, |_| Some(&handed), control));
    for assessed in [&served, &direct] {
        let skipped = ALL.map(|key| (key, SKIPPED)).to_vec();
        assert_eq!(tally(kinds(assessed)), (Failing::default(), skipped));
        assert_eq!(summary(&assessed.outcome), summary(&validate(bytes)));
    }
    assert_eq!((handed.asked.get(), handed.answered.get()), (0, 0));
}

/// Cancelled while the first kind's call waits for its handoff: the SDK
/// ends that call cancelled, the second kind is never asked, nothing is
/// asked again, and an answer handed over afterwards reaches nothing. The
/// selected operation and the direct call say the same.
#[test]
fn cancelled_during_the_work_it_stops_there_with_no_late_effect() {
    let document = TWO_KINDS.as_bytes();
    let expected = [
        ("a", SDK_CANCELLED),
        ("b", SKIPPED),
        ("op.a", SDK_CANCELLED),
        ("op.b", SKIPPED),
    ];
    for selected in [true, false] {
        let ((first, hand), (second, _unused)) = (handoff(), handoff());
        let supplied = |kind: &str| Some(if kind == FIRST { &first } else { &second });
        let host = trial(assessing(supplied));
        let control = CancellationToken::new();
        let caller = control.clone();
        let cancel = move || caller.cancel();
        let driven = if selected {
            let request = (document, control);
            meanwhile(host.serve(Some("assessDocument"), request).unwrap(), cancel)
        } else {
            meanwhile(assess(document, supplied, control), cancel)
        };
        assert!(driven.suspended >= 1 && driven.woken >= 1);
        let assessed = driven.output;
        assert_eq!(
            tally(kinds(&assessed)),
            (Failing::default(), expected.to_vec())
        );
        assert_eq!(summary(&assessed.outcome), summary(&validate(document)));
        assert_eq!((first.asked.get(), second.asked.get()), (1, 0));
        // The waiting call was dropped with the work: the answer stays unread.
        hand.over(FIRST);
        assert_eq!(first.answered.get(), 0);
        assert_eq!(
            first.answers.try_recv().ok(),
            Some(description(FIRST, STRICT))
        );
    }
}

/// What the kind data could not judge comes back as the direct count gives
/// it, one shared cause per kind; a document that does not conform, or is
/// outside the line, is judged and no kind data is taken.
#[test]
fn unassessed_evidence_and_unjudged_documents_pass_through_unchanged() {
    let host = trial(assessing(|_| None::<&Objects>));
    let bytes = DOCUMENT.as_bytes();
    let served = now(host
        .serve(Some("assess"), (bytes, CancellationToken::new()))
        .unwrap());
    let document = conformant(DOCUMENT);
    let direct = now(failing_kind_data(
        &document,
        |_| None::<&Objects>,
        CancellationToken::new(),
    ));
    let data = kinds(&served);
    let unsupplied = ALL.map(|key| (key, UNSUPPLIED)).to_vec();
    assert_eq!(tally(data), (Failing::default(), unsupplied));
    assert_eq!(tally(data), tally(&direct));
    let Cause::Undescribed(shared) = &data.unassessed[0].cause else {
        panic!("undescribed expected");
    };
    assert!((data.unassessed.iter()).all(
        |unassessed| matches!(&unassessed.cause, Cause::Undescribed(why) if Arc::ptr_eq(why, shared))
    ));
    for text in [DRAFT, V03] {
        let bytes = text.as_bytes();
        let served = now(host
            .serve(Some("assessDocument"), (bytes, CancellationToken::new()))
            .unwrap());
        assert!(served.kind_data.is_none());
        assert_eq!(summary(&served.outcome), summary(&validate(bytes)));
    }
}
