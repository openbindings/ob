//! Synthetic regression test for the candidate's async fold
//! (`reference/change/overlay/crates/validate/src/kind_data.rs`). It pins the
//! contract both callers now rely on: each kind described once, in
//! first-entry order, every kind before any entry is judged; `stop` read only
//! for an entry whose part was had; `breaks` handed the very schema `describe`
//! gave that entry's kind; a cause of its own kept past a stop. Compiles
//! against the candidate only (the baseline fold is synchronous).
//! Not run by the reviewer.
use ob_validate::{
    document_limits,
    kind_data::{self, Described, Entry, Failing, NoVerdict, Prepared},
};
use openbindings::{ConformantDocument, JsonValue};
use std::{
    borrow::Borrow,
    cell::{Cell, RefCell},
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

/// Sources a and c of test.first@1, b of test.second@1. op.a satisfies
/// [STRICT], op.c fails it, op.b's kind is undescribed.
const DOCUMENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"a":{"kind":"test.first@1"},"b":{"kind":"test.second@1"},"c":{"kind":"test.first@1"}},
"bindings":{"op.a":{"operation":"op","source":"a","data":{"path":"/a"}},
"op.b":{"operation":"op","source":"b","data":{"path":"/b"}},
"op.c":{"operation":"op","source":"c","data":{"path":1}}}}"#;

const STRICT: &str = r#"{"type":"object","properties":{"path":{"type":"string"}}}"#;

/// A schema tagged with the kind that described it.
struct Tagged {
    kind: String,
    schema: Prepared,
}

impl Borrow<Prepared> for Tagged {
    fn borrow(&self) -> &Prepared {
        &self.schema
    }
}

fn conformant() -> ConformantDocument {
    document_limits::validate(DOCUMENT.as_bytes())
        .unwrap()
        .conformant()
        .expect("conformant")
}

/// std thread parking; no runtime, no one-poll assumption.
fn block_on<F: Future>(work: F) -> F::Output {
    struct Unpark(thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut task = Context::from_waker(&waker);
    let mut work = pin!(work);
    for _ in 0..1000 {
        if let Poll::Ready(output) = work.as_mut().poll(&mut task) {
            return output;
        }
        thread::park_timeout(Duration::from_millis(10));
    }
    panic!("not ready within the bound");
}

/// The describer: test.first@1 gives [STRICT] for bindings and no source
/// schema; any other kind is "unsupplied".
fn describe_into(
    events: &RefCell<Vec<String>>,
) -> impl AsyncFnMut(&str) -> Described<Tagged, String> + '_ {
    async move |kind: &str| {
        events.borrow_mut().push(format!("describe {kind}"));
        if kind == "test.first@1" {
            let schema = kind_data::prepare(JsonValue::parse(STRICT).unwrap())
                .ok()
                .unwrap();
            Described {
                source: Ok(None),
                binding: Ok(Some(Tagged {
                    kind: kind.to_owned(),
                    schema,
                })),
            }
        } else {
            Described {
                source: Err("unsupplied".to_owned()),
                binding: Err("unsupplied".to_owned()),
            }
        }
    }
}

fn cause(why: NoVerdict<'_, String>) -> String {
    match why {
        NoVerdict::Undescribed(why) => why.clone(),
        NoVerdict::Undecided(_) => "undecided".to_owned(),
    }
}

#[test]
fn every_kind_is_described_once_in_order_before_any_rule_and_the_rule_gets_its_describer() {
    let document = conformant();
    let events = RefCell::new(Vec::new());
    let unassessed = RefCell::new(Vec::new());
    let failing = block_on(kind_data::failing(
        &document,
        describe_into(&events),
        |entry: &Entry, schema: &Tagged| {
            events
                .borrow_mut()
                .push(format!("breaks {} by {}", entry.key(), schema.kind));
            true
        },
        |entry, why| {
            unassessed
                .borrow_mut()
                .push((entry.key().to_owned(), cause(why)))
        },
    ));
    assert_eq!(
        events.into_inner(),
        [
            "describe test.first@1",
            "describe test.second@1",
            // Only op.a satisfies its schema; op.c fails it, so no rule.
            "breaks op.a by test.first@1",
        ]
    );
    // op.a by the rule, op.c by the schema.
    assert_eq!(
        failing,
        Failing {
            sources: 0,
            bindings: 2
        }
    );
    assert_eq!(
        unassessed.into_inner(),
        [
            ("b".to_owned(), "unsupplied".to_owned()),
            ("op.b".to_owned(), "unsupplied".to_owned())
        ]
    );
}

#[test]
fn stop_is_read_only_where_a_part_was_had_and_a_cause_of_its_own_is_kept() {
    let document = conformant();
    let events = RefCell::new(Vec::new());
    let unassessed = RefCell::new(Vec::new());
    let reads = Cell::new(0);
    let failing = block_on(kind_data::failing_until(
        &document,
        describe_into(&events),
        |entry: &Entry, _: &Tagged| {
            events.borrow_mut().push(format!("breaks {}", entry.key()));
            true
        },
        || {
            reads.set(reads.get() + 1);
            // Stops from the second read on: a is judged, nothing after.
            (reads.get() >= 2).then(|| "stopped".to_owned())
        },
        |entry, why| {
            unassessed
                .borrow_mut()
                .push((entry.key().to_owned(), cause(why)))
        },
    ));
    // a, c, op.a, op.c had their part; b and op.b did not.
    assert_eq!(reads.get(), 4, "not read during the describe pass");
    assert_eq!(
        events.into_inner(),
        ["describe test.first@1", "describe test.second@1"],
        "no rule once stopped"
    );
    assert_eq!(
        failing,
        Failing::default(),
        "op.c fails the schema but was stopped"
    );
    let pair = |k: &str, c: &str| (k.to_owned(), c.to_owned());
    assert_eq!(
        unassessed.into_inner(),
        [
            pair("b", "unsupplied"),
            pair("c", "stopped"),
            pair("op.a", "stopped"),
            pair("op.b", "unsupplied"),
            pair("op.c", "stopped"),
        ]
    );
}
