//! The consumer's count of failing kind data on its own, with a Kind
//! Descriptor implementation it supplies natively: no CLI, registry or
//! runtime in its graph. Its future is driven here by a std-only executor,
//! as an embedder's own would drive it. ob's
//! src/validate/kind_checks/supply.rs compares it with ob's plain and
//! --kinds paths on the same implementation.
use ob_validate::kind_data::Failing;
use ob_validate_host::{Cause, KindData, Undescribed, failing_kind_data};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError,
    KindSummary, LocalBoxKindDescriptor,
};
use std::{
    cell::Cell,
    convert::{Infallible, identity},
    future::{Ready, ready},
    pin::{Pin, pin},
    rc::Rc,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

/// Describes whatever it is asked as `named`, its binding data a string
/// path, counting how often it is asked. A deferred one answers on its
/// second poll; one holding the caller's token cancels it when asked.
struct Paths {
    named: Option<&'static str>,
    deferred: bool,
    cancels: Option<CancellationToken>,
    asked: Cell<usize>,
}

impl Paths {
    fn new(named: Option<&'static str>) -> Self {
        Self {
            named,
            deferred: false,
            cancels: None,
            asked: Cell::new(0),
        }
    }
}

/// An answer, ready when first polled or, deferred, after waking its task.
struct Answer(Option<KindDescription>, bool);

impl Future for Answer {
    type Output = Result<KindDescription, Infallible>;
    fn poll(mut self: Pin<&mut Self>, task: &mut Context<'_>) -> Poll<Self::Output> {
        if std::mem::take(&mut self.1) {
            task.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(Ok(self.0.take().expect("an answer polled once ready")))
    }
}

impl KindDescriptor for Paths {
    type Error = Infallible;
    type List<'a> = Ready<Result<Vec<KindSummary>, Infallible>>;
    type Describe<'a> = Answer;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        if let Some(caller) = &self.cancels {
            caller.cancel();
        }
        let kind = match self.named {
            Some(named) => named.to_owned(),
            None => request.kind().as_str().unwrap().into_owned(),
        };
        let text = format!(
            r#"{{"kind":"{kind}","description":"Test kind","supports":[],"bindingData":{{"type":"object","properties":{{"path":{{"type":"string"}}}}}}}}"#
        );
        let description = KindDescription::from_json(JsonValue::parse(text).unwrap()).unwrap();
        Answer(Some(description), self.deferred)
    }
}

/// Another native type: describes binding data as any object.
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
        let text = format!(
            r#"{{"kind":"{kind}","description":"Test kind","supports":[],"bindingData":{{"type":"object"}}}}"#
        );
        ready(Ok(KindDescription::from_json(
            JsonValue::parse(text).unwrap(),
        )
        .unwrap()))
    }
}

/// Two sources of one kind, so the kind is described once; two of its
/// bindings fail and one holds.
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

const TWO: Failing = Failing {
    sources: 0,
    bindings: 2,
};

fn conformant(text: &str) -> ConformantDocument {
    ob_validate::document_limits::validate(text.as_bytes())
        .unwrap()
        .conformant()
        .unwrap()
}

/// The embedder's executor: std's thread parking, and no runtime.
fn awaited<F: Future>(work: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut task = Context::from_waker(&waker);
    let mut work = pin!(work);
    loop {
        match work.as_mut().poll(&mut task) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// The keys left unassessed for want of their kind's schema, each for a
/// reason `why` accepts.
fn undescribed<E>(data: &KindData<E>, why: impl Fn(&Undescribed<E>) -> bool) -> Vec<&str> {
    (data.unassessed.iter())
        .map(|unassessed| {
            assert!(matches!(&unassessed.cause, Cause::Undescribed(cause) if why(cause)));
            unassessed.entry.key()
        })
        .collect()
}

/// The consumer stopped, once cancelled, before judging the entry.
const SKIPPED: &str = "skipped once cancelled";
/// The SDK's checked call ended with the caller's cancellation.
const SDK_CANCELLED: &str = "refused: cancelled";
/// The SDK's checked call refused an answer naming another kind.
const MISMATCHED: &str = "refused: kind mismatch";

/// Each key left unassessed, in document order, with its cause.
fn causes<E>(data: &KindData<E>) -> Vec<(&str, &'static str)> {
    (data.unassessed.iter())
        .map(|unassessed| {
            let cause = match &unassessed.cause {
                Cause::Cancelled => SKIPPED,
                Cause::Undescribed(why) => match &**why {
                    Undescribed::Refused(KindError::Cancelled) => SDK_CANCELLED,
                    Undescribed::Refused(KindError::KindMismatch) => MISMATCHED,
                    _ => "otherwise undescribed",
                },
                Cause::Undecided(_) => "undecided",
            };
            (unassessed.entry.key(), cause)
        })
        .collect()
}

#[test]
fn a_supplied_descriptor_answers_for_its_kind_alone() {
    let document = conformant(DOCUMENT);
    let valid = Paths::new(None);
    let supplied = |kind: &str| (kind == "test.paths@1").then_some(&valid);
    let counted = awaited(failing_kind_data(
        &document,
        supplied,
        CancellationToken::new(),
    ));
    assert_eq!(counted.failing, TWO);
    assert!(counted.unassessed.is_empty(), "every entry judged");
    assert_eq!(valid.asked.get(), 1, "described once per kind");
    // Missing: no verdict, so nothing is counted, and every entry says so.
    let missing = awaited(failing_kind_data::<Paths>(
        &document,
        |_| None,
        CancellationToken::new(),
    ));
    assert_eq!(missing.failing, Failing::default());
    assert_eq!(
        undescribed(&missing, |why| matches!(why, Undescribed::Unsupplied)),
        ALL
    );
    // Mismatched: the SDK's checked call refuses the answer.
    let other = Paths::new(Some("test.other@1"));
    let mismatched = awaited(failing_kind_data(
        &document,
        |_| Some(&other),
        CancellationToken::new(),
    ));
    assert_eq!(mismatched.failing, Failing::default());
    assert_eq!(
        undescribed(&mismatched, |why| matches!(
            why,
            Undescribed::Refused(KindError::KindMismatch)
        )),
        ALL
    );
    assert_eq!(other.asked.get(), 1, "asked, and refused");
}

#[test]
fn an_implementation_that_answers_later_is_awaited() {
    let document = conformant(DOCUMENT);
    let later = Paths {
        deferred: true,
        ..Paths::new(None)
    };
    let mut work = pin!(failing_kind_data(
        &document,
        |_| Some(&later),
        CancellationToken::new()
    ));
    // Not ready on the first poll, so polling once could not count it.
    let first = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    assert!(first.is_pending());
    let counted = awaited(work);
    assert_eq!(counted.failing, TWO);
    assert!(counted.unassessed.is_empty());
    assert_eq!(later.asked.get(), 1, "asked once, and awaited");
}

#[test]
fn cancellation_stops_asking_and_leaves_entries_unassessed() {
    // Cancelled before the call: nothing is asked or judged, and no entry
    // claims the SDK refused it.
    let document = conformant(DOCUMENT);
    let valid = Paths::new(None);
    let control = CancellationToken::new();
    control.cancel();
    let counted = awaited(failing_kind_data(&document, |_| Some(&valid), control));
    assert_eq!(counted.failing, Failing::default());
    assert_eq!(causes(&counted), ALL.map(|key| (key, SKIPPED)));
    assert_eq!(valid.asked.get(), 0);
    // Cancelled while the first kind is asked: the SDK's call ends
    // cancelled, and the second kind is never asked.
    let document = conformant(TWO_KINDS);
    let control = CancellationToken::new();
    let first = Paths {
        cancels: Some(control.clone()),
        ..Paths::new(None)
    };
    let second = Paths::new(None);
    let supplied = |kind: &str| {
        Some(if kind == "test.first@1" {
            &first
        } else {
            &second
        })
    };
    let counted = awaited(failing_kind_data(&document, supplied, control));
    assert_eq!(counted.failing, Failing::default());
    assert_eq!(
        causes(&counted),
        [
            ("a", SDK_CANCELLED),
            ("b", SKIPPED),
            ("op.a", SDK_CANCELLED),
            ("op.b", SKIPPED)
        ]
    );
    assert_eq!((first.asked.get(), second.asked.get()), (1, 0));
}

/// Cancelled while the second of two kinds is asked: what the first kind's
/// call gave is not relabelled as the SDK's refusal, and nothing is judged.
#[test]
fn cancellation_at_the_second_kind_keeps_what_the_first_gave() {
    let document = conformant(TWO_KINDS);
    for (first, was) in [
        // Described: not judged once cancelled, and not called refused.
        (Paths::new(None), SKIPPED),
        // Refused before the cancellation: the refusal is kept.
        (Paths::new(Some("test.other@1")), MISMATCHED),
    ] {
        let control = CancellationToken::new();
        let second = Paths {
            cancels: Some(control.clone()),
            ..Paths::new(None)
        };
        let supplied = |kind: &str| {
            Some(if kind == "test.first@1" {
                &first
            } else {
                &second
            })
        };
        let counted = awaited(failing_kind_data(&document, supplied, control));
        assert_eq!(counted.failing, Failing::default());
        assert_eq!(
            causes(&counted),
            [
                ("a", was),
                ("b", SDK_CANCELLED),
                ("op.a", was),
                ("op.b", SDK_CANCELLED)
            ]
        );
        assert_eq!((first.asked.get(), second.asked.get()), (1, 1));
    }
}

/// The embedder replaces the implementation it names, here across two
/// native types behind the SDK's one boxed type: the count follows, and the
/// one not named is not asked.
#[test]
fn a_replaced_supplier_moves_the_count() {
    let document = conformant(DOCUMENT);
    let (objects, paths) = (Rc::new(Objects::default()), Rc::new(Paths::new(None)));
    let first = LocalBoxKindDescriptor::<Infallible>::new(objects.clone(), identity);
    let second = LocalBoxKindDescriptor::<Infallible>::new(paths.clone(), identity);
    let counted = awaited(failing_kind_data(
        &document,
        |_| Some(&first),
        CancellationToken::new(),
    ));
    // Only op.bare, which holds no data, fails any object.
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(counted.failing, one);
    assert_eq!((objects.asked.get(), paths.asked.get()), (1, 0));
    let replaced = awaited(failing_kind_data(
        &document,
        |_| Some(&second),
        CancellationToken::new(),
    ));
    assert_eq!(replaced.failing, TWO);
    assert!(replaced.unassessed.is_empty());
    assert_eq!((objects.asked.get(), paths.asked.get()), (1, 1));
}
