//! Synthetic regression test for the candidate's `Ruled { by, schema }`
//! (`reference/change/overlay/crates/validate-host/src/lib.rs`). With two
//! kinds, each supplied by a different instance of one native type, the rule
//! must be handed the instance that described the binding's kind. The
//! existing `a_substituted_descriptor_brings_its_own_rule` (supply.rs) has one
//! kind only, so it cannot tell "the describer" from "the last described" or
//! "the first described". Not run by the reviewer.
use ob_validate::kind_data::Failing;
use ob_validate_host::{admit, failing_kind_data_ruled};
use openbindings::JsonValue;
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindSummary,
};
use std::{
    cell::{Cell, RefCell},
    convert::Infallible,
    future::{Ready, ready},
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

const TWO_KINDS: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"a":{"kind":"test.first@1"},"b":{"kind":"test.second@1"}},
"bindings":{"op.a":{"operation":"op","source":"a","data":{"path":"/a"}},
"op.b":{"operation":"op","source":"b","data":{"path":"/b"}}}}"#;

/// Binding data any object, under whatever kind it is asked.
struct Named {
    name: &'static str,
    asked: Cell<usize>,
}

impl KindDescriptor for Named {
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

#[test]
fn each_binding_is_ruled_by_the_instance_that_described_its_kind() {
    let document = admit(TWO_KINDS.as_bytes()).unwrap();
    let first = Named {
        name: "first",
        asked: Cell::new(0),
    };
    let second = Named {
        name: "second",
        asked: Cell::new(0),
    };
    let supplied = |kind: &str| match kind {
        "test.first@1" => Some(&first),
        "test.second@1" => Some(&second),
        _ => None,
    };
    let handed = RefCell::new(Vec::new());
    let data = block_on(failing_kind_data_ruled(
        &document,
        supplied,
        |by: &Named, key: &str| {
            handed.borrow_mut().push((key.to_owned(), by.name));
            by.name == "second"
        },
        CancellationToken::new(),
    ));
    assert_eq!(
        handed.into_inner(),
        [("op.a".to_owned(), "first"), ("op.b".to_owned(), "second")]
    );
    assert_eq!(
        data.failing,
        Failing {
            sources: 0,
            bindings: 1
        }
    );
    assert!(data.unassessed.is_empty());
    assert_eq!((first.asked.get(), second.asked.get()), (1, 1));
}
