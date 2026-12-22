//! AC-14: plain validate's count of failing kind data, shared with an
//! embedder that supplies its own Kind Descriptor implementation. Each test
//! takes one selected document and one supply, and compares ob's plain path
//! ([Checks::plain], which [Checks::built_in] runs with ob's built-ins), its
//! --kinds path ([Checks::run]) and the consumer
//! (`ob_validate_host::failing_kind_data`, awaited on ob's executor), on the
//! same implementation. The last test puts the consumer's selected host
//! (the trial OBI's assessDocument) beside the call plain ob validate makes,
//! on ob's real built-in kinds. The tests after it give that host, from the
//! trusted embedding, the rule plain validate passes as `breaks`, handed the
//! provider that described the kind; the last two stop the ruled count while
//! its rule runs, and substitute the provider. The final two hold plain
//! validate and the ruled count, the two callers of ob's one fold, to
//! --kinds, which walks the entries itself, and stop that fold mid-count.
use super::*;
use crate::kinds::{BindingProblem, Provider, Uncallable};
use ob_validate::kind_data::Failing;
use ob_validate_host::{Assessed, Cause, Host, KindData, Undescribed, admit, assess, assess_ruled};
use openbindings_kind_description::{KindDescription, KindDescriptor, KindError, KindSummary};
use std::{
    cell::{Cell, RefCell},
    future::{Ready, ready},
    pin::Pin,
    rc::Rc,
    task::{Context as TaskContext, Poll},
};

const KIND: &str = "test.supplied@1";

/// One source and three bindings of [KIND]: data that both schemas below
/// accept, data only the lenient one accepts, and none.
const DOCUMENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.supplied@1","data":{"root":"/"}}},
"bindings":{"op.ok":{"operation":"op","source":"s","data":{"path":"/a"}},
"op.bad":{"operation":"op","source":"s","data":{"path":1}},
"op.bare":{"operation":"op","source":"s"}}}"#;

/// Every entry of [DOCUMENT], in document order.
const ALL: [&str; 4] = ["s", "op.ok", "op.bad", "op.bare"];

/// The source holds; op.bad fails the schema and op.bare holds no data.
const STRICT: &str = r#""sourceData":{"type":"object","required":["root"]},"bindingData":{"type":"object","properties":{"path":{"type":"string"}}}"#;
/// The source holds data the kind carries none of; op.bare holds no data.
const LENIENT: &str = r#""bindingData":{"type":"object"}"#;
/// As [STRICT], but whether a string path satisfies it is undefined: its
/// pattern is not an ECMA-262 regular expression.
const UNDEFINED: &str = r#""sourceData":{"type":"object","required":["root"]},"bindingData":{"type":"object","properties":{"path":{"type":"string","pattern":"\\p{Foo}"}}}"#;

/// A native implementation describing `named` with `schemas`, counting how
/// often it is asked. A deferred one answers on its second poll.
struct Supplier {
    named: &'static str,
    schemas: &'static str,
    deferred: bool,
    asked: Cell<usize>,
}

impl Supplier {
    fn new(named: &'static str, schemas: &'static str) -> Rc<Self> {
        Rc::new(Self {
            named,
            schemas,
            deferred: false,
            asked: Cell::new(0),
        })
    }
}

/// An answer, ready when first polled or, deferred, after waking its task.
struct Answer(Option<io::Result<KindDescription>>, bool);

impl Future for Answer {
    type Output = io::Result<KindDescription>;
    fn poll(mut self: Pin<&mut Self>, task: &mut TaskContext<'_>) -> Poll<Self::Output> {
        if std::mem::take(&mut self.1) {
            task.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(self.0.take().expect("an answer polled once ready"))
    }
}

impl KindDescriptor for Supplier {
    type Error = io::Error;
    type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
    type Describe<'a> = Answer;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        let text = format!(
            r#"{{"kind":"{}","description":"Test kind","supports":[],{}}}"#,
            self.named, self.schemas
        );
        let description = openbindings::JsonValue::parse(text).unwrap();
        Answer(
            Some(Ok(KindDescription::from_json(description).unwrap())),
            self.deferred,
        )
    }
}

/// The selected document, as ob reads it.
fn selected() -> (Loaded, ConformantDocument) {
    let loaded = obi::Versioned::from_bytes(DOCUMENT.into())
        .loaded("t.obi.json")
        .ok()
        .unwrap();
    let doc = loaded.validation.conformant().unwrap();
    (loaded, doc)
}

/// `supplier` as ob's only provider of [KIND].
fn only(supplier: &Rc<Supplier>) -> Registry {
    let mut registry = Registry::default();
    registry.register(Provider::new(KIND, "built-in", supplier.clone()));
    registry
}

fn counted(checks: &Checks) -> Failing {
    Failing {
        sources: checks.failed_sources,
        bindings: checks.failed - checks.failed_sources,
    }
}

/// ob's plain path with `registry`.
fn plain(registry: &Registry) -> Failing {
    let (_, doc) = selected();
    counted(&Checks::plain(&doc, registry).unwrap())
}

/// ob's --kinds path on `text` with `registry`, its report rows kept.
fn listed(text: &str, registry: &Registry) -> Checks {
    let (loaded, doc) = read(text);
    let warned = Warnings::default();
    let output = Output {
        quiet: false,
        report: Some(json::Documents::default()),
        warnings: &warned,
        gone: Default::default(),
    };
    Checks::run("t.obi.json", &doc, &loaded, &output, registry).unwrap()
}

/// ob's --kinds path with `registry`: its count, its status and how many
/// entries it gave no verdict.
fn kinds(registry: &Registry) -> (Failing, Status, usize) {
    let checks = listed(DOCUMENT, registry);
    (counted(&checks), checks.status(), checks.unchecked)
}

/// `work` on ob's executor, as an embedder's would drive it.
fn awaited<F: Future>(work: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(work)
}

/// The consumer, `supplied` being the implementation it names for [KIND].
fn consumer<D: KindDescriptor>(supplied: Option<&D>) -> KindData<D::Error> {
    let (_, doc) = selected();
    awaited(ob_validate_host::failing_kind_data(
        &doc,
        |kind| supplied.filter(|_| kind == KIND),
        CancellationToken::new(),
    ))
}

/// The keys the consumer left unassessed for want of their kind's schema,
/// each for a reason `why` accepts.
fn undescribed<E>(data: &KindData<E>, why: impl Fn(&Undescribed<E>) -> bool) -> Vec<&str> {
    (data.unassessed.iter())
        .map(|unassessed| {
            assert!(matches!(&unassessed.cause, Cause::Undescribed(cause) if why(cause)));
            unassessed.entry.key()
        })
        .collect()
}

#[test]
fn a_valid_supplier_gives_every_path_the_same_count() {
    let strict = Supplier::new(KIND, STRICT);
    let registry = only(&strict);
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    assert_eq!(plain(&registry), two);
    assert_eq!(kinds(&registry), (two, Status::No, 0));
    let consumed = consumer(Some(&*strict));
    assert_eq!(consumed.failing, two);
    assert!(consumed.unassessed.is_empty(), "every entry judged");
    assert_eq!(strict.asked.get(), 3, "each path asks once for the kind");
    let (_, doc) = selected();
    assert_eq!(
        Checks::plain(&doc, &registry)
            .unwrap()
            .failing("ob validate t.obi.json")
            .as_deref(),
        Some(
            "the data of 2 bindings fails their kinds' checks; ob validate t.obi.json --kinds lists them"
        )
    );
}

#[test]
fn a_missing_supplier_gives_no_verdict_not_a_failure() {
    let none = Registry::default();
    assert_eq!(plain(&none), Failing::default());
    assert_eq!(kinds(&none), (Failing::default(), Status::NoVerdict, 4));
    // 0 failing, and nothing judged: not "nothing fails".
    let consumed = consumer::<Supplier>(None);
    assert_eq!(consumed.failing, Failing::default());
    assert_eq!(
        undescribed(&consumed, |why| matches!(why, Undescribed::Unsupplied)),
        ALL
    );
    // ob's own built-ins supply nothing for the kind: the path plain
    // validate runs.
    let (loaded, doc) = selected();
    let built_in = Checks::built_in("t.obi.json", &doc, &loaded).unwrap();
    assert_eq!(counted(&built_in), Failing::default());
}

#[test]
fn a_mismatched_supplier_is_refused_by_the_sdks_checked_call() {
    let other = Supplier::new("test.other@1", STRICT);
    let registry = only(&other);
    // The call Schemas::load makes, on the provider Registry::get selects.
    let described = awaited(registry.get(KIND).unwrap().descriptor().describe_kind(
        DescribeKindRequest::new(KIND).unwrap(),
        CancellationToken::new(),
    ));
    assert!(matches!(described, Err(KindError::KindMismatch)));
    assert_eq!(plain(&registry), Failing::default());
    assert_eq!(kinds(&registry), (Failing::default(), Status::NoVerdict, 4));
    let consumed = consumer(Some(&*other));
    assert_eq!(consumed.failing, Failing::default());
    assert_eq!(
        undescribed(&consumed, |why| matches!(
            why,
            Undescribed::Refused(KindError::KindMismatch)
        )),
        ALL
    );
    assert_eq!(other.asked.get(), 4, "asked every time, refused every time");
}

#[test]
fn a_replaced_supplier_moves_the_count_with_the_winner() {
    let lenient = Supplier::new(KIND, LENIENT);
    let strict = Supplier::new(KIND, STRICT);
    let mut registry = Registry::default();
    registry.register(Provider::new(KIND, "test.first", lenient.clone()));
    registry.register(Provider::new(KIND, "built-in", strict.clone()));
    let first = Failing {
        sources: 1,
        bindings: 1,
    };
    let second = Failing {
        sources: 0,
        bindings: 2,
    };
    // Providers that only describe rank by registration alone: being built
    // in breaks no tie there.
    assert_eq!(plain(&registry), first);
    assert_eq!(kinds(&registry).0, first);
    assert_eq!((lenient.asked.get(), strict.asked.get()), (2, 0));
    let (_, doc) = selected();
    assert_eq!(
        Checks::plain(&doc, &registry)
            .unwrap()
            .failing("ob validate t.obi.json")
            .as_deref(),
        Some(
            "the data of 1 source and 1 binding fails their kinds' checks; ob validate t.obi.json --kinds lists them"
        )
    );
    registry.pass_over(KIND, "test.first", None);
    assert_eq!(plain(&registry), second);
    assert_eq!(kinds(&registry).0, second);
    assert_eq!((lenient.asked.get(), strict.asked.get()), (3, 2));
    // The consumer ranks nothing: the embedder names the implementation.
    assert_eq!(consumer(Some(&*lenient)).failing, first);
    assert_eq!(consumer(Some(&*strict)).failing, second);
    // Given ob's selection as its supply, it counts as ob does for a
    // provider with no rule beyond its schemas: the selection stays at each
    // side's boundary.
    let selected = awaited(ob_validate_host::failing_kind_data(
        &doc,
        |kind| registry.get(kind),
        CancellationToken::new(),
    ));
    assert_eq!(selected.failing, second);
    assert!(selected.unassessed.is_empty());
}

/// The boundary: a built-in kind's rule beyond its schema (OpenAPI's target
/// check, say) is ob's provider's, and no Kind Descriptor carries it.
#[test]
fn a_rule_beyond_the_schema_is_the_clis_alone() {
    let strict = Supplier::new(KIND, STRICT);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    let mut registry = Registry::default();
    registry.register(
        Provider::new(KIND, "built-in", strict.clone()).with_binding_check(Rc::new(
            move |_, key| {
                seen.borrow_mut().push(key.to_owned());
                BindingCheck::Problem(BindingProblem {
                    code: "test.rule".into(),
                    at: "",
                    message: "breaks the kind's rule".into(),
                    hint: None,
                    explanation: None,
                })
            },
        )),
    );
    let ruled = Failing {
        sources: 0,
        bindings: 3,
    };
    assert_eq!(plain(&registry), ruled);
    // Only data its schema accepts is put to the rule for the count. --kinds
    // asks it again of a binding whose data fails, for its wording alone.
    assert_eq!(*asked.borrow(), ["op.ok"]);
    assert_eq!(kinds(&registry).0, ruled);
    assert_eq!(*asked.borrow(), ["op.ok", "op.ok", "op.bad"]);
    let consumed = consumer(Some(&*strict));
    assert_eq!(
        consumed.failing,
        Failing {
            sources: 0,
            bindings: 2
        }
    );
    assert!(consumed.unassessed.is_empty());
    // Data the rule says this ob cannot call holds, on both CLI paths.
    let mut registry = Registry::default();
    registry.register(
        Provider::new(KIND, "built-in", strict.clone()).with_binding_check(Rc::new(|_, _| {
            BindingCheck::Uncallable(Uncallable {
                at: "",
                reason: "test.unsupported-profile".into(),
                problem: None,
            })
        })),
    );
    assert_eq!(plain(&registry).bindings, 2);
    assert_eq!(kinds(&registry).0.bindings, 2);
}

/// An implementation that answers later is awaited, as ob awaits it on its
/// runtime: the consumer counts as ob does.
#[test]
fn an_implementation_that_answers_later_is_awaited() {
    let later = Rc::new(Supplier {
        named: KIND,
        schemas: STRICT,
        deferred: true,
        asked: Cell::new(0),
    });
    let registry = only(&later);
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    assert_eq!(plain(&registry), two);
    assert_eq!(kinds(&registry).0, two);
    let consumed = consumer(Some(&*later));
    assert_eq!(consumed.failing, two);
    assert!(consumed.unassessed.is_empty());
    assert_eq!(later.asked.get(), 3);
}

/// An entry the evaluator gives no verdict on is not counted on any path,
/// and the consumer says which and why, beside the entries that fail.
#[test]
fn an_undefined_result_is_unassessed_on_every_path() {
    let undefined = Supplier::new(KIND, UNDEFINED);
    let registry = only(&undefined);
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    assert_eq!(plain(&registry), two);
    assert_eq!(kinds(&registry), (two, Status::No, 1));
    let consumed = consumer(Some(&*undefined));
    assert_eq!(consumed.failing, two);
    let unassessed: Vec<_> = (consumed.unassessed.iter())
        .map(|unassessed| {
            let undefined = matches!(
                &unassessed.cause,
                Cause::Undecided(ValueOutcome::Undefined { .. })
            );
            (unassessed.entry.key(), undefined)
        })
        .collect();
    assert_eq!(unassessed, [("op.ok", true)]);
}

// ---- The consumer's selected host beside plain ob validate

/// The selected application OBI: the consumer's trial OBI, which declares
/// assessDocument. It is never a document under test.
const TRIAL: &[u8] = include_bytes!("../../../crates/validate-host/tests/fixtures/assess.obi.json");

/// The kind ob builds in that the documents under test use.
const OPENAPI: &str = "local.openapi-3.1.r3";

/// ob's validate tests' embedded OpenAPI document (tests/validate.rs,
/// `embedded`): one path, /notes.
const ARTIFACT: &str = r#"{"openapi":"3.1.0","info":{"title":"Notes","version":"1"},"paths":{"/notes":{"get":{"responses":{"200":{"description":"The notes"}}}}}}"#;

/// A document under test: one operation, list, and one source embedding
/// [ARTIFACT], with `extra` after its document and `bindings`.
fn openapi(extra: &str, bindings: &str) -> String {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"list":{{}}}},"sources":{{"api":{{"kind":"{OPENAPI}","data":{{"document":{ARTIFACT}{extra}}}}}}},"bindings":{{{bindings}}}}}"#
    )
}

/// `work` on the executor [Checks::plain] builds.
fn on_plain_runtime<F: Future>(work: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(work)
}

/// The document under test as ob reads it.
fn read(text: &str) -> (Loaded, ConformantDocument) {
    let loaded = obi::Versioned::from_bytes(text.as_bytes().to_vec())
        .loaded("t.obi.json")
        .ok()
        .unwrap();
    let doc = loaded.validation.conformant().unwrap();
    (loaded, doc)
}

/// Plain ob validate's count and warning: the call warn_about_kind_data
/// makes, with ob's built-ins and their rules.
fn plain_validate(text: &str) -> (Failing, Option<String>) {
    let (loaded, doc) = read(text);
    let checks = Checks::built_in("t.obi.json", &doc, &loaded).unwrap();
    (counted(&checks), checks.failing("ob validate t.obi.json"))
}

/// What the host gave of the kind data: the count, and each key unassessed.
fn of_host(assessed: &Assessed<io::Error>) -> (Failing, Vec<String>) {
    let data = (assessed.kind_data.as_ref()).expect("a conformant document's kind data");
    let unassessed = (data.unassessed.iter())
        .map(|unassessed| unassessed.entry.key().to_owned())
        .collect();
    (data.failing, unassessed)
}

/// The selected host's assessDocument, with ob's built-ins as the embedder's
/// supply, beside plain ob validate. Schema verdicts agree to the entry. The
/// one difference is the built-in OpenAPI target rule, which no Kind
/// Descriptor carries. A caller's cancellation is the host's to honour, and
/// plain validate has no caller token. So an operation shared by the two
/// would have to drop the rule, take `breaks` (which `kind_data::failing`
/// already does), or pick one cancellation policy for both.
#[test]
fn the_selected_host_on_obs_built_ins_differs_from_plain_validate_by_the_target_rule_alone() {
    // The implementations plain validate asks, named by the embedder.
    let builtins = crate::installed_kinds::builtins();
    let run = async |request: (&[u8], CancellationToken)| {
        let (bytes, control) = request;
        assess(bytes, |kind: &str| builtins.get(kind), control).await
    };
    let host = Host::associate(admit(TRIAL).unwrap(), "assessDocument", run).unwrap();
    let hosted = |text: &str| -> Assessed<io::Error> {
        let request = (text.as_bytes(), CancellationToken::new());
        on_plain_runtime(host.serve(Some("assessKindData"), request).unwrap())
    };

    // Live parity: source data the built-in source schema rejects.
    let extra = openapi(r#","extra":1"#, "");
    let source = Failing {
        sources: 1,
        bindings: 0,
    };
    assert_eq!(
        plain_validate(&extra),
        (
            source,
            Some(
                "the data of 1 source fails its kind's check; ob validate t.obi.json --kinds lists it"
                    .into()
            )
        )
    );
    assert_eq!(of_host(&hosted(&extra)), (source, vec![]));

    // Mismatch: a target the embedded document lacks satisfies the binding
    // schema and breaks the built-in rule beyond it.
    let targets = openapi(
        "",
        r#""list.0":{"operation":"list","source":"api","data":{"path":"/notes","method":"get"}},
"list.1":{"operation":"list","source":"api","data":{"path":"/nowhere","method":"get"}}"#,
    );
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(
        plain_validate(&targets),
        (
            one,
            Some(
                "the data of 1 binding fails its kind's check; ob validate t.obi.json --kinds lists it"
                    .into()
            )
        )
    );
    let assessed = hosted(&targets);
    assert_eq!(of_host(&assessed), (Failing::default(), vec![]));
    let ob_validate_host::Outcome::Judged { validation, .. } = &assessed.outcome else {
        panic!("a judged document expected");
    };
    assert_eq!(validation.report().conclusion, Conformance::Conformant);
    // The whole difference is the rule plain validate passes as `breaks`.
    let (_, doc) = read(&targets);
    let provider = builtins.get(OPENAPI).unwrap();
    let broken: Vec<_> = ["list.0", "list.1"]
        .into_iter()
        .filter(|key| breaks(&provider.check_binding(&doc, key)))
        .collect();
    assert_eq!(broken, ["list.1"]);

    // The caller's token stops the host's work. Plain validate takes none.
    let control = CancellationToken::new();
    control.cancel();
    let request = (targets.as_bytes(), control);
    let cancelled = on_plain_runtime(host.serve(Some("assess"), request).unwrap());
    let data = cancelled.kind_data.as_ref().unwrap();
    assert_eq!(data.failing, Failing::default());
    assert_eq!(data.unassessed.len(), 3);
    assert!((data.unassessed.iter()).all(|u| matches!(u.cause, Cause::Cancelled)));

    // The document under test is not the application: neither its operation
    // nor validate.obi.json's is the host's, and a refusal starts nothing.
    for name in ["list", "validateDocument"] {
        let refused = host.serve(Some(name), (targets.as_bytes(), CancellationToken::new()));
        assert_eq!(
            refused.err(),
            Some(ob_validate_host::Refusal::Unknown(name.into()))
        );
    }
}

// ---- The same rule, supplied to the selected host by the trusted embedding

/// The rule beyond the kinds' schemas that plain validate passes to the
/// shared fold as `breaks` ([Checks::plain]): the check of `provider`, of
/// which only a problem counts ([breaks]). It is ob's providers'. The count
/// hands it the provider that described the binding's kind, as plain
/// validate takes both from the one its registry selects, so nothing looks a
/// provider up again. Neither a Kind Descriptor's answer nor the application
/// OBI carries it.
fn plain_rule(provider: &Provider, doc: &ConformantDocument, key: &str) -> bool {
    breaks(&provider.check_binding(doc, key))
}

/// [openapi]'s two targets, and a third whose source references its OpenAPI
/// document instead of embedding it, so the built-in rule cannot tell
/// (tests/validate.rs, `kinds_warnings_follow_the_result_line`).
fn targets_and_reference() -> String {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"list":{{}}}},"sources":{{"api":{{"kind":"{OPENAPI}","data":{{"document":{ARTIFACT}}}}},"remote":{{"kind":"{OPENAPI}","data":{{"location":"https://api.example.com/openapi.json"}}}}}},"bindings":{{"list.0":{{"operation":"list","source":"api","data":{{"path":"/notes","method":"get"}}}},"list.1":{{"operation":"list","source":"api","data":{{"path":"/nowhere","method":"get"}}}},"list.2":{{"operation":"list","source":"remote","data":{{"path":"/notes","method":"get"}}}}}}}}"#
    )
}

/// With plain validate's rule supplied, the selected host counts as plain
/// ob validate does on ob's real built-ins. The observed mismatch stays for
/// the schema-only operation. Trusted code selects which of the two serves the
/// one declared operation.
#[test]
fn given_plain_validates_rule_the_selected_host_counts_as_plain_validate() {
    let builtins = crate::installed_kinds::builtins();
    // Each binding the rule is asked of, and where the document it was given is.
    let asked = RefCell::new(Vec::new());
    let with_rule = async |request: (&[u8], CancellationToken)| {
        let (bytes, control) = request;
        let recorded = |provider: &Provider, doc: &ConformantDocument, key: &str| {
            let at = std::ptr::from_ref(doc).addr();
            asked.borrow_mut().push((at, key.to_owned()));
            plain_rule(provider, doc, key)
        };
        assess_ruled(bytes, |kind: &str| builtins.get(kind), recorded, control).await
    };
    let schema_only = async |request: (&[u8], CancellationToken)| {
        let (bytes, control) = request;
        assess(bytes, |kind: &str| builtins.get(kind), control).await
    };
    // One application OBI and operation. Trusted code selects what serves it.
    let ruled_host = Host::associate(admit(TRIAL).unwrap(), "assessDocument", with_rule).unwrap();
    let schema_host =
        Host::associate(admit(TRIAL).unwrap(), "assessDocument", schema_only).unwrap();
    assert_eq!(ruled_host.key(), schema_host.key());
    let hosted = |text: &str, control: CancellationToken| -> Assessed<io::Error> {
        let request = (text.as_bytes(), control);
        on_plain_runtime(ruled_host.serve(Some("assessKindData"), request).unwrap())
    };
    let schema_hosted = |text: &str| -> Assessed<io::Error> {
        let request = (text.as_bytes(), CancellationToken::new());
        on_plain_runtime(schema_host.serve(Some("assessKindData"), request).unwrap())
    };

    // A source the schema rejects: counted alike, and no source is put to
    // the rule.
    let extra = openapi(r#","extra":1"#, "");
    let source = Failing {
        sources: 1,
        bindings: 0,
    };
    assert_eq!(plain_validate(&extra).0, source);
    assert_eq!(
        of_host(&hosted(&extra, CancellationToken::new())),
        (source, vec![])
    );
    assert!(asked.borrow().is_empty());

    // A defect (list.1), a target met (list.0) and one the rule cannot
    // check (list.2): the defect alone counts, as for plain validate.
    let text = targets_and_reference();
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(
        plain_validate(&text),
        (
            one,
            Some(
                "the data of 1 binding fails its kind's check; ob validate t.obi.json --kinds lists it"
                    .into()
            )
        )
    );
    let assessed = hosted(&text, CancellationToken::new());
    assert_eq!(of_host(&assessed), (one, vec![]));
    let ob_validate_host::Outcome::Judged { validation, .. } = &assessed.outcome else {
        panic!("a judged document expected");
    };
    assert_eq!(validation.report().conclusion, Conformance::Conformant);
    // Each binding is put to the rule once, against the one document of the
    // request's one admission.
    let (at, keys): (Vec<_>, Vec<_>) = asked.take().into_iter().unzip();
    assert_eq!(keys, ["list.0", "list.1", "list.2"]);
    assert!(at.windows(2).all(|pair| pair[0] == pair[1]));
    let (_, doc) = read(&text);
    let provider = builtins.get(OPENAPI).unwrap();
    assert!(matches!(
        provider.check_binding(&doc, "list.2"),
        BindingCheck::NotChecked(_)
    ));
    let broken: Vec<_> = (keys.iter().map(String::as_str))
        .filter(|key| breaks(&provider.check_binding(&doc, key)))
        .collect();
    assert_eq!(broken, ["list.1"]);
    // Without the rule, the observed schema-only count, unchanged.
    assert_eq!(of_host(&schema_hosted(&text)), (Failing::default(), vec![]));

    // A cancelled caller: nothing is judged, so nothing is put to the rule.
    let control = CancellationToken::new();
    control.cancel();
    let cancelled = hosted(&text, control);
    let data = cancelled.kind_data.as_ref().unwrap();
    assert_eq!(data.failing, Failing::default());
    assert_eq!(data.unassessed.len(), 5);
    assert!((data.unassessed.iter()).all(|u| matches!(u.cause, Cause::Cancelled)));
    // A refused name starts nothing either.
    let refused = ruled_host.serve(Some("list"), (text.as_bytes(), CancellationToken::new()));
    assert_eq!(
        refused.err(),
        Some(ob_validate_host::Refusal::Unknown("list".into()))
    );
    assert!(asked.borrow().is_empty());
}

/// One source and five bindings of [KIND], each named for what [answer]
/// says of it. op.rejected's data fails [STRICT]'s binding schema.
const RULED: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.supplied@1","data":{"root":"/"}}},
"bindings":{"op.met":{"operation":"op","source":"s","data":{"path":"/met"}},
"op.defect":{"operation":"op","source":"s","data":{"path":"/defect"}},
"op.uncallable":{"operation":"op","source":"s","data":{"path":"/uncallable"}},
"op.unknown":{"operation":"op","source":"s","data":{"path":"/unknown"}},
"op.rejected":{"operation":"op","source":"s","data":{"path":1}}}}"#;

/// The bindings of [RULED] whose data [STRICT] accepts, in document order:
/// those, and only those, the count puts to the rule.
const SATISFIED: [&str; 4] = ["op.met", "op.defect", "op.uncallable", "op.unknown"];

/// The kind's rule for a binding of [RULED]. It would call op.rejected a
/// defect too, if it were asked.
fn answer(key: &str) -> BindingCheck {
    match key {
        "op.defect" | "op.rejected" => BindingCheck::Problem(BindingProblem {
            code: "test.rule".into(),
            at: "",
            message: "breaks the kind's rule".into(),
            hint: None,
            explanation: None,
        }),
        "op.uncallable" => BindingCheck::Uncallable(Uncallable {
            at: "",
            reason: "test.unsupported-profile".into(),
            problem: None,
        }),
        "op.unknown" => BindingCheck::NotChecked(Unchecked {
            at: "/path",
            what: "target",
            why: "references its document instead of embedding it".into(),
            pull_checks: false,
            code: None,
        }),
        _ => BindingCheck::Met,
    }
}

/// `provider` with [answer] as its rule, recording each key it is asked of
/// in `seen`, as ob's only provider of [KIND].
fn ruled(provider: Provider, seen: &Rc<RefCell<Vec<String>>>) -> Registry {
    let seen = seen.clone();
    let mut registry = Registry::default();
    registry.register(provider.with_binding_check(Rc::new(move |_, key| {
        seen.borrow_mut().push(key.to_owned());
        answer(key)
    })));
    registry
}

/// Given the rule of the provider plain validate selects, the host counts a
/// defect, and not data this ob cannot call or could not check. It asks the
/// rule once of each binding whose data the schema accepts, and never of one
/// it rejects.
#[test]
fn given_the_same_rule_the_host_counts_a_defect_alone_as_plain_validate() {
    let strict = Supplier::new(KIND, STRICT);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let registry = ruled(Provider::new(KIND, "built-in", strict.clone()), &seen);
    let run = async |request: (&[u8], CancellationToken)| {
        let (bytes, control) = request;
        assess_ruled(bytes, |kind: &str| registry.get(kind), plain_rule, control).await
    };
    let host = Host::associate(admit(TRIAL).unwrap(), "assessDocument", run).unwrap();
    let (_, doc) = read(RULED);
    // op.defect breaks the rule, and op.rejected fails the schema.
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    assert_eq!(counted(&Checks::plain(&doc, &registry).unwrap()), two);
    assert_eq!(seen.take(), SATISFIED);
    let request = (RULED.as_bytes(), CancellationToken::new());
    let assessed = on_plain_runtime(host.serve(Some("assess"), request).unwrap());
    assert_eq!(of_host(&assessed), (two, vec![]));
    assert_eq!(seen.take(), SATISFIED);
    // Only a problem counts, the rule's answer of op.rejected included.
    let breaking: Vec<_> = (SATISFIED.into_iter().chain(["op.rejected"]))
        .filter(|key| breaks(&answer(key)))
        .collect();
    assert_eq!(breaking, ["op.defect", "op.rejected"]);
    // The schema-only count, on the same supply, asks no rule.
    let schema_only = awaited(ob_validate_host::failing_kind_data(
        &doc,
        |kind| registry.get(kind),
        CancellationToken::new(),
    ));
    assert_eq!(
        schema_only.failing,
        Failing {
            sources: 0,
            bindings: 1
        }
    );
    assert!(seen.borrow().is_empty());
    assert_eq!(strict.asked.get(), 3, "each count asks once for the kind");
}

/// A native implementation of [KIND] describing [STRICT] that cancels the
/// caller's token `caller` when asked, as a caller does while a call is in
/// progress.
struct Cancels {
    caller: CancellationToken,
    asked: Cell<usize>,
}

impl KindDescriptor for Cancels {
    type Error = io::Error;
    type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
    type Describe<'a> = Ready<io::Result<KindDescription>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        self.caller.cancel();
        let text =
            format!(r#"{{"kind":"{KIND}","description":"Test kind","supports":[],{STRICT}}}"#);
        let description = openbindings::JsonValue::parse(text).unwrap();
        ready(Ok(KindDescription::from_json(description).unwrap()))
    }
}

/// Cancelled during the kind's call, the host ends as the SDK ends the
/// call. That is `KindError::Cancelled`, kept for every entry of the kind,
/// whether or not the rule is supplied, and the rule is never asked. Plain
/// validate's own token is never the caller's, so on the same registry it
/// counts and asks the rule as before. The cancellation policies stay apart.
#[test]
fn cancelled_during_the_call_the_supplied_rule_is_not_asked() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    for rule_supplied in [true, false] {
        let caller = CancellationToken::new();
        let cancels = Rc::new(Cancels {
            caller: caller.clone(),
            asked: Cell::new(0),
        });
        let registry = ruled(Provider::new(KIND, "built-in", cancels.clone()), &seen);
        let run = async |request: (&[u8], CancellationToken)| {
            let (bytes, control) = request;
            let supplied = |kind: &str| registry.get(kind);
            if rule_supplied {
                assess_ruled(bytes, supplied, plain_rule, control).await
            } else {
                assess(bytes, supplied, control).await
            }
        };
        let host = Host::associate(admit(TRIAL).unwrap(), "assessDocument", run).unwrap();
        let request = (RULED.as_bytes(), caller.clone());
        let assessed = on_plain_runtime(host.serve(Some("assessDocument"), request).unwrap());
        let data = assessed.kind_data.as_ref().unwrap();
        assert_eq!(data.failing, Failing::default());
        assert_eq!(data.unassessed.len(), 6, "the source and five bindings");
        assert!((data.unassessed.iter()).all(|u| matches!(
            &u.cause,
            Cause::Undescribed(why) if matches!(**why, Undescribed::Refused(KindError::Cancelled))
        )));
        assert_eq!(cancels.asked.get(), 1);
        assert!(seen.borrow().is_empty(), "rule supplied: {rule_supplied}");
        // Plain validate on the same registry.
        let (_, doc) = read(RULED);
        let two = Failing {
            sources: 0,
            bindings: 2,
        };
        assert_eq!(counted(&Checks::plain(&doc, &registry).unwrap()), two);
        assert_eq!(seen.take(), SATISFIED);
        assert_eq!(cancels.asked.get(), 2);
    }
}

/// Cancelled while the rule runs, by the rule itself (pair review C3): the
/// token is read again before each entry. What was judged before stays
/// counted, and the binding whose rule cancelled keeps the answer that rule
/// completed. Every later entry is [Cause::Cancelled]: none is put to the
/// rule or counted, op.rejected included, though its data fails the schema.
/// The kind is asked once. Plain validate on the same registry is unchanged.
#[test]
fn cancelled_while_the_rule_runs_no_later_entry_is_judged() {
    let (_, doc) = read(RULED);
    for (cancels_at, judged, bindings) in [("op.met", 1, 0), ("op.defect", 2, 1)] {
        let strict = Supplier::new(KIND, STRICT);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let registry = ruled(Provider::new(KIND, "built-in", strict.clone()), &seen);
        let control = CancellationToken::new();
        let rule = |provider: &Provider, key: &str| {
            let broken = plain_rule(provider, &doc, key);
            if key == cancels_at {
                control.cancel();
            }
            broken
        };
        let data = awaited(ob_validate_host::failing_kind_data_ruled(
            &doc,
            |kind| registry.get(kind),
            rule,
            control.clone(),
        ));
        assert!(control.is_cancelled());
        assert_eq!(seen.take(), &SATISFIED[..judged], "{cancels_at}");
        assert_eq!(
            data.failing,
            Failing {
                sources: 0,
                bindings
            }
        );
        let cancelled: Vec<_> = (data.unassessed.iter())
            .map(|unassessed| {
                assert!(matches!(unassessed.cause, Cause::Cancelled));
                unassessed.entry.key()
            })
            .collect();
        let later: Vec<_> = (SATISFIED[judged..].iter().copied())
            .chain(["op.rejected"])
            .collect();
        assert_eq!(cancelled, later, "{cancels_at}");
        assert_eq!(strict.asked.get(), 1);
        let two = Failing {
            sources: 0,
            bindings: 2,
        };
        assert_eq!(counted(&Checks::plain(&doc, &registry).unwrap()), two);
        assert_eq!(seen.take(), SATISFIED);
    }
}

/// The rule is that of the implementation that described the kind (pair
/// review R1). The embedder substitutes, for the provider ob's registry
/// selects, another of [KIND] with the same schemas and no rule beyond them.
/// The count follows the substitute, as plain validate does when its
/// registry selects that one: `supplied` is asked once, the rule is handed
/// exactly what it named, and the replaced provider's rule is never asked.
/// Supplied the selected provider, the same rule counts as plain validate
/// on the registry.
#[test]
fn a_substituted_descriptor_brings_its_own_rule() {
    let (_, doc) = read(RULED);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let strict = Supplier::new(KIND, STRICT);
    let registry = ruled(Provider::new(KIND, "built-in", strict), &seen);
    let mut substitute = Registry::default();
    substitute.register(Provider::new(KIND, "built-in", Supplier::new(KIND, STRICT)));
    let rejected = Failing {
        sources: 0,
        bindings: 1,
    };
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    assert_eq!(
        counted(&Checks::plain(&doc, &substitute).unwrap()),
        rejected
    );
    assert_eq!(counted(&Checks::plain(&doc, &registry).unwrap()), two);
    assert_eq!(seen.take(), SATISFIED);
    for (named, expected, asked) in [
        (substitute.get(KIND).unwrap(), rejected, &[][..]),
        (registry.get(KIND).unwrap(), two, &SATISFIED[..]),
    ] {
        let looked_up = Cell::new(0);
        let supplied = |kind: &str| {
            looked_up.set(looked_up.get() + 1);
            (kind == KIND).then_some(named)
        };
        let handed = RefCell::new(Vec::new());
        let rule = |provider: &Provider, doc: &ConformantDocument, key: &str| {
            handed.borrow_mut().push(std::ptr::eq(provider, named));
            plain_rule(provider, doc, key)
        };
        let request = CancellationToken::new();
        let assessed = on_plain_runtime(assess_ruled(RULED.as_bytes(), supplied, rule, request));
        assert_eq!(of_host(&assessed), (expected, vec![]));
        assert_eq!(looked_up.get(), 1, "one kind, resolved once");
        assert_eq!(*handed.borrow(), [true; SATISFIED.len()]);
        assert_eq!(seen.take(), asked);
    }
}

// ---- ob's one fold, at both its callers

/// A source of [KIND] and one of a kind nothing supplies, then bindings of
/// each, the other kind's between those of [KIND]. op.rejected's data fails
/// [STRICT]'s binding schema, and [answer] calls op.defect a defect.
const MIXED: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.supplied@1","data":{"root":"/"}},
"u":{"kind":"test.unsupplied@1","data":{"root":"/"}}},
"bindings":{"op.met":{"operation":"op","source":"s","data":{"path":"/met"}},
"op.defect":{"operation":"op","source":"s","data":{"path":"/defect"}},
"op.elsewhere":{"operation":"op","source":"u","data":{"path":"/met"}},
"op.rejected":{"operation":"op","source":"s","data":{"path":1}}}}"#;

/// Each entry `data` left unassessed, in document order, as `key: cause`.
fn causes<E>(data: &KindData<E>) -> Vec<String> {
    (data.unassessed.iter())
        .map(|unassessed| {
            let cause: String = match &unassessed.cause {
                Cause::Undescribed(why) => match &**why {
                    Undescribed::Unsupplied => "unsupplied".into(),
                    Undescribed::Unaskable(_) => "unaskable".into(),
                    Undescribed::Refused(error) => format!("refused {error:?}"),
                    Undescribed::Unprepared(_) => "unprepared".into(),
                },
                Cause::Undecided(ValueOutcome::Undefined { .. }) => "undefined".into(),
                Cause::Undecided(_) => "undecided".into(),
                Cause::Cancelled => "cancelled".into(),
            };
            format!("{}: {cause}", unassessed.entry.key())
        })
        .collect()
}

/// As [causes], each cause in the reason --kinds gives for it
/// ([Schemas::load], [Checks::run]). --kinds has none for `cancelled`.
fn reasons<E>(data: &KindData<E>) -> Vec<String> {
    (data.unassessed.iter())
        .map(|unassessed| {
            let reason = match &unassessed.cause {
                Cause::Undescribed(why) => match &**why {
                    Undescribed::Unsupplied | Undescribed::Unaskable(_) => "kind-unsupported",
                    Undescribed::Refused(_) => "delegate-unavailable",
                    Undescribed::Unprepared(_) => "schema-undetermined",
                },
                Cause::Undecided(_) => "schema-undetermined",
                Cause::Cancelled => "cancelled",
            };
            format!("{}: {reason}", unassessed.entry.key())
        })
        .collect()
}

/// Each entry --kinds gave no verdict, in document order, as `key: reason`,
/// read from its report rows.
fn unjudged(checks: &Checks) -> Vec<String> {
    let member = |row: &Json, name: &str| match row {
        Json::Object(members) => members.iter().find_map(|(named, value)| match value {
            Json::String(text) if *named == name => Some(text.clone()),
            _ => None,
        }),
        _ => None,
    };
    (checks.rows.iter())
        .filter(|&row| member(row, "outcome").as_deref() == Some("no-verdict"))
        .map(|row| {
            let (key, reason) = (member(row, "key"), member(row, "reason"));
            format!("{}: {}", key.unwrap(), reason.unwrap())
        })
        .collect()
}

/// The differential control. The fold's two callers, plain validate
/// ([Checks::plain]) and the consumer's ruled count, given one provider and
/// its rule and never cancelled, against --kinds ([Checks::run]), which
/// takes neither `failing` nor `failing_until`: it walks the entries itself
/// with the explained evaluation. On every document and supply of this
/// file, the three counts agree, the two callers put the same bindings to
/// the rule in the same order, and the consumer leaves unassessed exactly
/// the entries --kinds gives no verdict, in order and for the same reason.
#[test]
fn both_callers_of_the_one_fold_agree_with_kinds_when_nothing_is_cancelled() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let strict = || Provider::new(KIND, "built-in", Supplier::new(KIND, STRICT));
    let cases = [
        (DOCUMENT.to_owned(), only(&Supplier::new(KIND, STRICT))),
        (DOCUMENT.to_owned(), only(&Supplier::new(KIND, LENIENT))),
        (DOCUMENT.to_owned(), only(&Supplier::new(KIND, UNDEFINED))),
        (
            DOCUMENT.to_owned(),
            only(&Supplier::new("test.other@1", STRICT)),
        ),
        (DOCUMENT.to_owned(), Registry::default()),
        (RULED.to_owned(), ruled(strict(), &seen)),
        (MIXED.to_owned(), ruled(strict(), &seen)),
        (
            openapi(r#","extra":1"#, ""),
            crate::installed_kinds::builtins(),
        ),
        (targets_and_reference(), crate::installed_kinds::builtins()),
    ];
    let mut unassessed = 0;
    for (case, (text, registry)) in cases.iter().enumerate() {
        let (_, doc) = read(text);
        let plain = counted(&Checks::plain(&doc, registry).unwrap());
        let plain_asked = seen.take();
        let rule = |provider: &Provider, key: &str| plain_rule(provider, &doc, key);
        let hosted = on_plain_runtime(ob_validate_host::failing_kind_data_ruled(
            &doc,
            |kind| registry.get(kind),
            rule,
            CancellationToken::new(),
        ));
        assert_eq!(seen.take(), plain_asked, "case {case}");
        let control = listed(text, registry);
        // --kinds asks the rule again, for its wording alone.
        seen.borrow_mut().clear();
        assert_eq!(
            [plain, hosted.failing],
            [counted(&control); 2],
            "case {case}"
        );
        assert_eq!(reasons(&hosted), unjudged(&control), "case {case}");
        unassessed += hosted.unassessed.len();
    }
    // UNDEFINED's op.ok, the mismatch's and the missing supply's 4 each, and
    // MIXED's u and op.elsewhere: the comparison is not of empty lists alone.
    assert_eq!(unassessed, 11);
}

/// The targeted stop. On [MIXED], the rule cancels the caller's token in its
/// call of op.met or op.defect. The one fold reads the token at each entry
/// whose part was had, and only there: an entry judged before stays
/// counted, the cancelling binding keeps its rule's answer, a later entry of
/// [KIND] is `cancelled`, not evaluated or put to the rule (op.rejected,
/// which fails the schema, is not counted), and the unsupplied kind's later
/// op.elsewhere keeps its own cause. Uncancelled, the count is plain
/// validate's. The kind is asked once, and plain validate, which never
/// stops, is unchanged on the same registry.
#[test]
fn cancelled_mid_count_later_entries_keep_their_own_causes() {
    let (_, doc) = read(MIXED);
    let two = Failing {
        sources: 0,
        bindings: 2,
    };
    for (cancels_at, judged, bindings, expected) in [
        (
            None,
            2,
            2,
            &["u: unsupplied", "op.elsewhere: unsupplied"][..],
        ),
        (
            Some("op.met"),
            1,
            0,
            &[
                "u: unsupplied",
                "op.defect: cancelled",
                "op.elsewhere: unsupplied",
                "op.rejected: cancelled",
            ][..],
        ),
        (
            Some("op.defect"),
            2,
            1,
            &[
                "u: unsupplied",
                "op.elsewhere: unsupplied",
                "op.rejected: cancelled",
            ][..],
        ),
    ] {
        let strict = Supplier::new(KIND, STRICT);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let registry = ruled(Provider::new(KIND, "built-in", strict.clone()), &seen);
        let control = CancellationToken::new();
        let rule = |provider: &Provider, key: &str| {
            let broken = plain_rule(provider, &doc, key);
            if Some(key) == cancels_at {
                control.cancel();
            }
            broken
        };
        let data = awaited(ob_validate_host::failing_kind_data_ruled(
            &doc,
            |kind| registry.get(kind),
            rule,
            control.clone(),
        ));
        let case = format!("{cancels_at:?}");
        assert_eq!(control.is_cancelled(), cancels_at.is_some(), "{case}");
        assert_eq!(seen.take(), &["op.met", "op.defect"][..judged], "{case}");
        assert_eq!(
            data.failing,
            Failing {
                sources: 0,
                bindings
            },
            "{case}"
        );
        assert_eq!(causes(&data), expected, "{case}");
        assert_eq!(strict.asked.get(), 1, "{case}");
        assert_eq!(counted(&Checks::plain(&doc, &registry).unwrap()), two);
        assert_eq!(seen.take(), ["op.met", "op.defect"]);
    }
}
