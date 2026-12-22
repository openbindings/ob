//! The selected application: one OBI declaring validateDocument,
//! assessDocument and formatDocument, the first two served. assessDocument's
//! work awaits a native Kind Descriptor that answers from another thread.
//! Each behaviour is shown through the trial host and through the same work
//! wired directly to the SDK.
use crate::{
    drive::{meanwhile, now},
    host::{Host, Served, Setup},
};
use ob_validate::kind_data::Failing;
use ob_validate_host::{Assessed, Cause, KindData, Outcome, Refusal, Undescribed, admit, validate};
use openbindings::{Conformance, ConformantDocument, JsonValue};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError, KindSummary,
};
use std::{
    cell::Cell,
    convert::Infallible,
    future::{Ready, ready},
    pin::Pin,
    sync::mpsc,
};

const SELECTED: &[u8] = include_bytes!("selected.obi.json");
/// Another OBI, whose formatting operation is aliased validate.
const REDIRECTING: &str =
    r#"{"openbindings":"0.2.0","operations":{"formatDocument":{"aliases":["validate"]}}}"#;
const TASKS: &str = include_str!("../../../../tests/fixtures/validate/tasks.obi.json");
const DRAFT: &str = include_str!("../../../../tests/fixtures/validate/draft.obi.json");
const V03: &str = r#"{"openbindings":"0.3.0","operations":{}}"#;

// ---- The application, as its trusted code writes it

/// The operations the application implements: tags the host copies and
/// never compares.
#[derive(Clone, Copy)]
enum Op {
    Validate,
    Assess,
}

/// The trusted association, by exact canonical key.
const SERVED: [(&str, Op); 2] = [
    ("validateDocument", Op::Validate),
    ("assessDocument", Op::Assess),
];

/// Either operation's value, typed and unchanged.
enum Answer<E> {
    Validated(Outcome),
    Assessed(Assessed<E>),
}

/// What each operation does, shared by both wirings: ob_validate_host's own
/// functions, counted as they are entered.
struct Work<'s, D: 's> {
    supplied: &'s dyn Fn(&str) -> Option<&'s D>,
    entered: Cell<usize>,
}

impl<'s, D: KindDescriptor + 's> Work<'s, D> {
    fn new(supplied: &'s dyn Fn(&str) -> Option<&'s D>) -> Self {
        Self {
            supplied,
            entered: Cell::new(0),
        }
    }

    fn validate(&self, bytes: &[u8]) -> Outcome {
        self.entered.set(self.entered.get() + 1);
        validate(bytes)
    }

    async fn assess(&self, bytes: &[u8], control: CancellationToken) -> Assessed<D::Error> {
        self.entered.set(self.entered.get() + 1);
        ob_validate_host::assess(bytes, self.supplied, control).await
    }
}

/// The application's one implementation: an exhaustive match on the tag.
fn implementation<'s, D: KindDescriptor + 's>(
    work: &Work<'s, D>,
) -> impl for<'b> AsyncFn(Op, &'b [u8], CancellationToken) -> Answer<D::Error> {
    async move |op: Op, bytes: &[u8], control: CancellationToken| match op {
        Op::Validate => Answer::Validated(work.validate(bytes)),
        Op::Assess => Answer::Assessed(work.assess(bytes, control).await),
    }
}

/// Through the trial host: the selected OBI, the association and `run`.
fn hosted<R>(run: R) -> Host<Op, R> {
    Host::select(SELECTED, &SERVED, run).unwrap()
}

/// Direct wiring's setup: the caller admits the OBI and checks the keys its
/// code matches. Its duplicates and conflicts are match arms, which the
/// compiler checks.
fn direct_setup(obi: &[u8]) -> Result<ConformantDocument, Setup> {
    let obi = admit(obi).map_err(Setup::Obi)?;
    for key in ["validateDocument", "assessDocument"] {
        obi.operation(key).ok_or(Setup::NotAKey(key))?;
    }
    Ok(obi)
}

/// The same behaviour wired directly to the SDK, as this application's
/// caller writes it: the name resolved, the key matched by its text, the
/// control checked, the work called.
fn direct<'s, D: KindDescriptor + 's>(
    obi: &ConformantDocument,
    name: Option<&str>,
    bytes: &[u8],
    control: CancellationToken,
    work: &Work<'s, D>,
) -> Result<impl Future<Output = Served<Answer<D::Error>>>, Refusal> {
    let name = name
        .filter(|name| !name.is_empty())
        .ok_or(Refusal::Missing)?;
    let operation =
        (obi.operation_identified_by(name)).ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
    let assessing = match operation.key() {
        "validateDocument" => false,
        "assessDocument" => true,
        key => return Err(Refusal::Unserved(key.to_owned())),
    };
    Ok(async move {
        if control.is_cancelled() {
            return Served::NotStarted;
        }
        Served::Ran(if assessing {
            Answer::Assessed(work.assess(bytes, control).await)
        } else {
            Answer::Validated(work.validate(bytes))
        })
    })
}

// ---- Supplied natively

const KIND: &str = "test.paths@1";
const FIRST: &str = "test.first@1";

/// Two sources of one kind, so the kind is described once; under [STRICT]
/// two of its bindings fail, under [LENIENT] one.
const DOCUMENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.paths@1"},"t":{"kind":"test.paths@1"}},
"bindings":{"op.ok":{"operation":"op","source":"s","data":{"path":"/a"}},
"op.bad":{"operation":"op","source":"t","data":{"path":1}},
"op.bare":{"operation":"op","source":"s"}}}"#;

/// Every entry of [DOCUMENT], in document order.
const ALL: [&str; 5] = ["s", "t", "op.ok", "op.bad", "op.bare"];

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

/// A native Kind Descriptor whose answer comes from another thread. Asked,
/// its call suspends until `released`, then takes the description handed
/// over before the release. It never answers by itself.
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

// ---- Reading results

fn ran<A>(served: Served<A>) -> A {
    match served {
        Served::Ran(value) => value,
        Served::NotStarted => panic!("not started"),
    }
}

fn assessed<E>(served: Served<Answer<E>>) -> Assessed<E> {
    match ran(served) {
        Answer::Assessed(value) => value,
        Answer::Validated(_) => panic!("validated, not assessed"),
    }
}

fn validated<E>(served: Served<Answer<E>>) -> Outcome {
    match ran(served) {
        Answer::Validated(outcome) => outcome,
        Answer::Assessed(_) => panic!("assessed, not validated"),
    }
}

/// What a caller reads first of an outcome, to compare two.
fn facts(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Unsupported(refusal) => format!("unsupported {}", refusal.declared()),
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => {
            let report = validation.report();
            let external = (external.as_ref()).map(|external| match external {
                Ok(externals) => Ok(externals.schemas.len()),
                Err(refusal) => Err(refusal.code.to_string()),
            });
            format!(
                "{:?} {} {external:?} {failing_examples:?}",
                report.conclusion,
                report.findings.len()
            )
        }
    }
}

/// The consumer stopped, once cancelled, before judging the entry.
const SKIPPED: &str = "skipped once cancelled";
/// The SDK's checked call ended with the caller's cancellation.
const SDK_CANCELLED: &str = "refused: cancelled";

/// The count, and each key left unassessed in document order with its cause.
fn tally<E>(data: &KindData<E>) -> (Failing, Vec<(&str, &'static str)>) {
    let causes = (data.unassessed.iter())
        .map(|unassessed| {
            let cause = match &unassessed.cause {
                Cause::Cancelled => SKIPPED,
                Cause::Undescribed(why) => match &**why {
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

// ---- Tests

/// Trusted code's keys are taken exactly, against the one OBI it selects,
/// admitted under ob's limits. Absent or aliased keys, a key associated
/// twice, agreeing or not, and an OBI not admitted, are refused by
/// `select`, which is given no implementation to call; another OBI's alias
/// cannot redirect a key. One implementation for two keys is accepted. A
/// good selection asks nothing either.
#[test]
fn setup_takes_exact_keys_and_refuses_bad_config_before_any_work() {
    let refused = |obi: &[u8], served: &[(&'static str, Op)]| Host::select(obi, served, ()).err();
    assert_eq!(refused(SELECTED, &[]), Some(Setup::Unassociated));
    let absent = [("bundleDocument", Op::Validate)];
    assert_eq!(
        refused(SELECTED, &absent),
        Some(Setup::NotAKey("bundleDocument"))
    );
    // The selected OBI's own alias is not a key.
    let aliased = [("validate", Op::Validate), ("assessDocument", Op::Assess)];
    assert_eq!(
        refused(SELECTED, &aliased),
        Some(Setup::NotAKey("validate"))
    );
    // Another OBI cannot take the association through an alias of its own.
    let redirecting = REDIRECTING.as_bytes();
    assert_eq!(
        refused(redirecting, &SERVED),
        Some(Setup::NotAKey("validateDocument"))
    );
    let by_alias = [("validate", Op::Validate)];
    assert_eq!(
        refused(redirecting, &by_alias),
        Some(Setup::NotAKey("validate"))
    );
    // The association is scoped to this application's OBI.
    assert_eq!(
        refused(TASKS.as_bytes(), &SERVED),
        Some(Setup::NotAKey("validateDocument"))
    );
    // A key is associated once, whether or not the implementations agree.
    let twice = [
        ("validateDocument", Op::Validate),
        ("validateDocument", Op::Validate),
    ];
    assert_eq!(
        refused(SELECTED, &twice),
        Some(Setup::Duplicate("validateDocument"))
    );
    let two_ways = [
        ("validateDocument", Op::Validate),
        ("validateDocument", Op::Assess),
    ];
    assert_eq!(
        refused(SELECTED, &two_ways),
        Some(Setup::Duplicate("validateDocument"))
    );
    // One implementation may serve two keys; that relaxes neither rule.
    let one_for_two = [
        ("validateDocument", Op::Assess),
        ("assessDocument", Op::Assess),
    ];
    assert_eq!(refused(SELECTED, &one_for_two), None);
    let shared_twice = [
        ("validateDocument", Op::Validate),
        ("formatDocument", Op::Validate),
        ("validateDocument", Op::Assess),
    ];
    assert_eq!(
        refused(SELECTED, &shared_twice),
        Some(Setup::Duplicate("validateDocument"))
    );
    let shared_by_alias = [("formatDocument", Op::Validate), ("validate", Op::Validate)];
    assert_eq!(
        refused(redirecting, &shared_by_alias),
        Some(Setup::NotAKey("validate"))
    );
    assert_eq!(
        refused(V03.as_bytes(), &SERVED),
        Some(Setup::Obi(Refusal::ObiUnsupported {
            declared: "0.3.0".into()
        }))
    );
    assert_eq!(
        refused(DRAFT.as_bytes(), &SERVED),
        Some(Setup::Obi(Refusal::ObiNotConformant(
            Conformance::NonConformant
        )))
    );
    assert!(matches!(refused(b"", &SERVED), Some(Setup::Obi(_))));
    // Direct wiring refuses the same absent keys, by its own copy of them.
    let absent = |obi: &[u8]| direct_setup(obi).err();
    assert_eq!(
        absent(redirecting),
        Some(Setup::NotAKey("validateDocument"))
    );
    assert_eq!(
        absent(TASKS.as_bytes()),
        Some(Setup::NotAKey("validateDocument"))
    );

    let objects = Objects::default();
    let supplied = |_: &str| Some(&objects);
    let work = Work::new(&supplied);
    let _host = hosted(implementation(&work));
    let _obi = direct_setup(SELECTED).unwrap();
    assert_eq!((work.entered.get(), objects.asked.get()), (0, 0));
}

/// A request names its operation by key or alias, and the one selection
/// resolves it: missing, unknown and declared-but-unserved names start
/// nothing, as wired directly. Both operations answer from the one
/// admission, as the direct calls do.
#[test]
fn requests_by_key_or_alias_are_refused_or_served_from_one_selection() {
    let objects = Objects::default();
    let lenient = |kind: &str| (kind == KIND).then_some(&objects);
    let work = Work::new(&lenient);
    let host = hosted(implementation(&work));
    let obi = direct_setup(SELECTED).unwrap();
    let bytes = DOCUMENT.as_bytes();
    let refusals = |name: Option<&str>| {
        let hosted = host.serve(name, bytes, CancellationToken::new()).err();
        let wired = direct(&obi, name, bytes, CancellationToken::new(), &work).err();
        assert_eq!(hosted, wired);
        hosted
    };
    assert_eq!(refusals(None), Some(Refusal::Missing));
    assert_eq!(refusals(Some("")), Some(Refusal::Missing));
    for unknown in ["validat", "listTasks", "assessKindData"] {
        assert_eq!(
            refusals(Some(unknown)),
            Some(Refusal::Unknown(unknown.into()))
        );
    }
    let unserved = Some(Refusal::Unserved("formatDocument".into()));
    assert_eq!(refusals(Some("formatDocument")), unserved);
    assert_eq!((work.entered.get(), objects.asked.get()), (0, 0));

    let fresh = CancellationToken::new;
    let outcome = validated(now(host.serve(Some("validate"), bytes, fresh()).unwrap()));
    assert_eq!(facts(&outcome), facts(&validate(bytes)));
    assert_eq!(objects.asked.get(), 0, "validateDocument asks no kind");
    let served = assessed(now(host.serve(Some("assess"), bytes, fresh()).unwrap()));
    let wired = assessed(now(
        direct(&obi, Some("assess"), bytes, fresh(), &work).unwrap()
    ));
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(tally(kinds(&served)), (one, vec![]));
    assert_eq!(tally(kinds(&served)), tally(kinds(&wired)));
    assert_eq!(facts(&served.outcome), facts(&outcome));
    assert_eq!((work.entered.get(), objects.asked.get()), (3, 2));
}

/// Trusted code assigns one implementation to two declared keys. A request
/// for either key, by key or alias, runs it once and answers alike; the key
/// left out stays unserved, by key or alias; a cancelled control starts
/// neither. The implementation is told its tag, not which key was asked.
#[test]
fn one_implementation_may_serve_two_declared_keys() {
    let objects = Objects::default();
    let supplied = |_: &str| Some(&objects);
    let work = Work::new(&supplied);
    let bytes = DOCUMENT.as_bytes();
    let fresh = CancellationToken::new;
    let shared = [
        ("validateDocument", Op::Validate),
        ("formatDocument", Op::Validate),
    ];
    let host = Host::select(SELECTED, &shared, implementation(&work)).unwrap();
    for name in ["validateDocument", "validate", "formatDocument"] {
        let outcome = validated(now(host.serve(Some(name), bytes, fresh()).unwrap()));
        assert_eq!(facts(&outcome), facts(&validate(bytes)), "{name}");
    }
    for name in ["assessDocument", "assess"] {
        let refused = host.serve(Some(name), bytes, fresh()).err();
        assert_eq!(
            refused,
            Some(Refusal::Unserved("assessDocument".into())),
            "{name}"
        );
    }
    let control = CancellationToken::new();
    control.cancel();
    for name in ["validate", "formatDocument"] {
        let served = now(host.serve(Some(name), bytes, control.clone()).unwrap());
        assert!(matches!(served, Served::NotStarted), "{name}");
    }
    assert_eq!((work.entered.get(), objects.asked.get()), (3, 0));

    let shared = [
        ("assessDocument", Op::Assess),
        ("formatDocument", Op::Assess),
    ];
    let host = Host::select(SELECTED, &shared, implementation(&work)).unwrap();
    let by_alias = assessed(now(host.serve(Some("assess"), bytes, fresh()).unwrap()));
    let by_other = assessed(now(host
        .serve(Some("formatDocument"), bytes, fresh())
        .unwrap()));
    assert_eq!(tally(kinds(&by_other)), tally(kinds(&by_alias)));
    let refused = host.serve(Some("validate"), bytes, fresh()).err();
    assert_eq!(refused, Some(Refusal::Unserved("validateDocument".into())));
    assert_eq!((work.entered.get(), objects.asked.get()), (5, 2));
}

/// One selection serves both operations. assessDocument's native call
/// really suspends: the executor polls again only once woken, and the
/// wake is the handoff from the helper thread. validateDocument then
/// answers from the same host, asking no kind. Wired directly, through its
/// own handoff, the count is the same.
#[test]
fn the_native_call_suspends_until_woken_and_the_same_host_serves_both() {
    let bytes = DOCUMENT.as_bytes();
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    let (handed, hand) = handoff();
    let strict = |kind: &str| (kind == KIND).then_some(&handed);
    let work = Work::new(&strict);
    let host = hosted(implementation(&work));
    let work_of = host.serve(Some("assessDocument"), bytes, CancellationToken::new());
    let driven = meanwhile(work_of.unwrap(), move || hand.over(KIND));
    assert!(driven.woken >= 1, "suspended, then woken");
    let served = assessed(driven.output);
    assert_eq!(tally(kinds(&served)), (two, vec![]));
    assert_eq!((handed.asked.get(), handed.answered.get()), (1, 1));
    let work_of = host.serve(Some("validateDocument"), bytes, CancellationToken::new());
    let outcome = validated(now(work_of.unwrap()));
    assert_eq!(facts(&outcome), facts(&served.outcome));
    assert_eq!((handed.asked.get(), work.entered.get()), (1, 2));

    let (handed, hand) = handoff();
    let strict = |kind: &str| (kind == KIND).then_some(&handed);
    let work = Work::new(&strict);
    let obi = direct_setup(SELECTED).unwrap();
    let work_of = direct(&obi, Some("assess"), bytes, CancellationToken::new(), &work);
    let driven = meanwhile(work_of.unwrap(), move || hand.over(KIND));
    assert!(driven.woken >= 1, "suspended, then woken");
    assert_eq!(
        tally(kinds(&assessed(driven.output))),
        tally(kinds(&served))
    );
    assert_eq!((handed.asked.get(), handed.answered.get()), (1, 1));
}

/// Already cancelled, or dropped unpolled, nothing starts: no work is
/// entered, so no document is judged and no kind is asked. The result says
/// so, apart from any judgement. Wired directly, the same, by its own check.
#[test]
fn already_cancelled_or_never_polled_nothing_starts() {
    let (handed, _hand) = handoff();
    let supplied = |_: &str| Some(&handed);
    let work = Work::new(&supplied);
    let host = hosted(implementation(&work));
    let obi = direct_setup(SELECTED).unwrap();
    let bytes = DOCUMENT.as_bytes();
    drop(
        host.serve(Some("assess"), bytes, CancellationToken::new())
            .unwrap(),
    );
    drop(direct(&obi, Some("assess"), bytes, CancellationToken::new(), &work).unwrap());
    let control = CancellationToken::new();
    control.cancel();
    for name in ["validateDocument", "assess"] {
        let served = now(host.serve(Some(name), bytes, control.clone()).unwrap());
        assert!(matches!(served, Served::NotStarted), "{name}");
        let wired = now(direct(&obi, Some(name), bytes, control.clone(), &work).unwrap());
        assert!(matches!(wired, Served::NotStarted), "{name}");
    }
    assert_eq!((work.entered.get(), handed.asked.get()), (0, 0));
}

/// The host, not the implementation, makes the work lazy: an implementation
/// that is a closure doing its work before returning a ready future is not
/// called before the first poll, nor once cancelled.
#[test]
fn the_host_makes_even_an_eager_implementation_lazy() {
    let entered = Cell::new(0);
    let eager = |_: Op, bytes: &[u8], _: CancellationToken| {
        entered.set(entered.get() + 1);
        ready(bytes.len())
    };
    let host = hosted(eager);
    let bytes = &b"x"[..];
    drop(
        host.serve(Some("validate"), bytes, CancellationToken::new())
            .unwrap(),
    );
    let control = CancellationToken::new();
    control.cancel();
    let served = now(host.serve(Some("assess"), bytes, control).unwrap());
    assert!(matches!(served, Served::NotStarted));
    assert_eq!(entered.get(), 0);
    let served = now(host
        .serve(Some("assess"), bytes, CancellationToken::new())
        .unwrap());
    assert!(matches!(served, Served::Ran(1)));
    assert_eq!(entered.get(), 1);
}

/// Cancelled from the helper thread while the first kind's native call is
/// pending: the cancellation wakes the task, the SDK ends that call, the
/// second kind is never asked, the work is entered once and not again, and
/// no other supplier or operation answers in its place. An answer handed
/// over afterwards reaches nothing. Wired directly, the same.
#[test]
fn cancelled_while_pending_it_ends_once_with_no_retry_or_fallback() {
    let document = TWO_KINDS.as_bytes();
    let expected = vec![
        ("a", SDK_CANCELLED),
        ("b", SKIPPED),
        ("op.a", SDK_CANCELLED),
        ("op.b", SKIPPED),
    ];
    let obi = direct_setup(SELECTED).unwrap();
    for through_host in [true, false] {
        let ((first, hand), (second, _unused)) = (handoff(), handoff());
        let supplied = |kind: &str| Some(if kind == FIRST { &first } else { &second });
        let work = Work::new(&supplied);
        let host = hosted(implementation(&work));
        let control = CancellationToken::new();
        let caller = control.clone();
        let cancel = move || caller.cancel();
        let driven = if through_host {
            let work_of = host.serve(Some("assessDocument"), document, control.clone());
            meanwhile(work_of.unwrap(), cancel)
        } else {
            let work_of = direct(
                &obi,
                Some("assessDocument"),
                document,
                control.clone(),
                &work,
            );
            meanwhile(work_of.unwrap(), cancel)
        };
        assert!(driven.woken >= 1, "woken by the cancellation");
        let served = assessed(driven.output);
        assert_eq!(
            tally(kinds(&served)),
            (Failing::default(), expected.clone())
        );
        assert_eq!(facts(&served.outcome), facts(&validate(document)));
        let asked = (first.asked.get(), second.asked.get(), work.entered.get());
        assert_eq!(asked, (1, 0, 1));
        hand.over(FIRST);
        assert_eq!(first.answered.get(), 0);
    }
}

/// The host checks the control once, before calling the work. A cancel
/// that lands after that check, while the document is judged, cannot stop
/// the judgement: the SDK's document validation takes no control. The
/// cancel here is made where such a cancel would first be seen, at the
/// start of the work: the judgement is whole, and only the kind data stops.
#[test]
fn once_started_the_synchronous_judgement_runs_whole() {
    let (handed, _hand) = handoff();
    let supplied = |_: &str| Some(&handed);
    let run = async |_: Op, bytes: &[u8], control: CancellationToken| {
        control.cancel();
        ob_validate_host::assess(bytes, &supplied, control).await
    };
    let host = hosted(run);
    let bytes = DOCUMENT.as_bytes();
    let work_of = host.serve(Some("assess"), bytes, CancellationToken::new());
    let served = ran(now(work_of.unwrap()));
    assert_eq!(facts(&served.outcome), facts(&validate(bytes)));
    let skipped = ALL.map(|key| (key, SKIPPED)).to_vec();
    assert_eq!(tally(kinds(&served)), (Failing::default(), skipped));
    assert_eq!(handed.asked.get(), 0);
}
