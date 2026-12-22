//! AC-14 route-table trial (trial/README.md), test code only. This is the
//! pair review's smallest extraction: a table from each exact key an
//! application serves to the application's own closed type, and nothing
//! that calls an implementation. Two applications use the same lookup. Each
//! serves two operations whose native payloads and results share nothing,
//! and each keeps its own cancellation policy. It needs only the candidate's
//! `ob-validate-host` and edits no existing file.
#[path = "ac14_routes/routes.rs"]
mod routes;

use ob_validate::{document_limits, kind_data::Failing};
use ob_validate_host::{
    Assessed, Cause, KindData, Outcome, Refusal, Undescribed, admit, assess, validate,
};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError, KindSummary,
};
use routes::{Routes, Setup};
use std::{
    cell::{Cell, RefCell},
    convert::Infallible,
    future::{Ready, poll_fn, ready},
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

/// validateDocument, checkDocument, assessDocument and formatDocument.
const DOCUMENTS: &[u8] = include_bytes!("ac14_routes/documents.obi.json");
/// Another application: listTasks, completeTask, createTask, notifications.send.
const TASKS: &[u8] = include_bytes!("../../../tests/fixtures/validate/tasks.obi.json");
const DRAFT: &[u8] = include_bytes!("../../../tests/fixtures/validate/draft.obi.json");

/// Two kinds, each with one source and one binding. Every entry, in
/// document order: a, b, op.a, op.b.
const TWO_KINDS: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"a":{"kind":"test.first@1"},"b":{"kind":"test.second@1"}},
"bindings":{"op.a":{"operation":"op","source":"a","data":{"path":"/a"}},
"op.b":{"operation":"op","source":"b","data":{"path":1}}}}"#;

const STRICT: &str = r#""bindingData":{"type":"object","properties":{"path":{"type":"string"}}}"#;
const LENIENT: &str = r#""bindingData":{"type":"object"}"#;

fn parsed(kind: &str, schemas: &str) -> KindDescription {
    let text = format!(r#"{{"kind":"{kind}","description":"Test kind","supports":[],{schemas}}}"#);
    KindDescription::from_json(JsonValue::parse(text).unwrap()).unwrap()
}

// ---- The documents application: native payloads and results of ob's own

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doc {
    Validate,
    Assess,
}

/// Two keys deliberately served by one implementation.
const DOCS: [(&str, Doc); 3] = [
    ("validateDocument", Doc::Validate),
    ("checkDocument", Doc::Validate),
    ("assessDocument", Doc::Assess),
];

enum Judged<E> {
    Outcome(Outcome),
    Assessed(Assessed<E>),
}

impl<E> Judged<E> {
    fn outcome(self) -> Outcome {
        let Judged::Outcome(outcome) = self else {
            panic!("an outcome")
        };
        outcome
    }
    fn assessed(self) -> Assessed<E> {
        let Judged::Assessed(assessed) = self else {
            panic!("an assessment")
        };
        assessed
    }
}

/// The documents application's host, as its embedder writes it. It has no
/// cancellation policy of its own: `validate` takes no token, and `assess`
/// decides for itself what `control` means.
fn documents<'d, D: KindDescriptor + 'd>(
    routes: &Routes<Doc>,
    name: Option<&str>,
    bytes: &[u8],
    supplied: impl Fn(&str) -> Option<&'d D>,
    control: CancellationToken,
) -> Result<impl Future<Output = Judged<D::Error>>, Refusal> {
    let routed = routes.route(name)?;
    Ok(async move {
        match routed {
            Doc::Validate => Judged::Outcome(validate(bytes)),
            Doc::Assess => Judged::Assessed(assess(bytes, supplied, control).await),
        }
    })
}

/// A native Kind Descriptor that answers at once: binding data any object.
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
        ready(Ok(parsed(&kind, LENIENT)))
    }
}

/// A native Kind Descriptor whose call suspends until `released`, which
/// another thread may do, and then answers [STRICT].
#[derive(Default)]
struct Waits {
    released: CancellationToken,
    asked: Cell<usize>,
    answered: Cell<usize>,
}

type Waiting<'a> = Pin<Box<dyn Future<Output = Result<KindDescription, Infallible>> + 'a>>;

impl KindDescriptor for Waits {
    type Error = Infallible;
    type List<'a> = Ready<Result<Vec<KindSummary>, Infallible>>;
    type Describe<'a> = Waiting<'a>;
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
        Box::pin(async move {
            self.released.cancelled().await;
            self.answered.set(self.answered.get() + 1);
            Ok(parsed(&kind, STRICT))
        })
    }
}

// ---- The tasks application: native payloads and results of its own

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Todo {
    List,
    Complete,
}

const TODO: [(&str, Todo); 2] = [("listTasks", Todo::List), ("completeTask", Todo::Complete)];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Task {
    id: &'static str,
    done: bool,
}

struct TaskId<'a>(&'a str);

#[derive(Debug, PartialEq, Eq)]
enum Problem {
    NoSuchTask,
}

#[derive(Debug, PartialEq, Eq)]
struct Stopped;

struct Store {
    tasks: RefCell<Vec<Task>>,
    /// Released once the list is loaded; listTasks waits for it.
    loaded: CancellationToken,
    completed: Cell<usize>,
    listed: Cell<usize>,
}

fn store(loaded: bool) -> Store {
    let store = Store {
        tasks: RefCell::new(vec![Task {
            id: "t_1",
            done: false,
        }]),
        loaded: CancellationToken::new(),
        completed: Cell::new(0),
        listed: Cell::new(0),
    };
    if loaded {
        store.loaded.cancel();
    }
    store
}

/// completeTask: synchronous, takes no token, marks the task done.
fn complete(store: &Store, id: TaskId<'_>) -> Result<Task, Problem> {
    store.completed.set(store.completed.get() + 1);
    let mut tasks = store.tasks.borrow_mut();
    let task = (tasks.iter_mut().find(|task| task.id == id.0)).ok_or(Problem::NoSuchTask)?;
    task.done = true;
    Ok(task.clone())
}

/// listTasks: waits until the store is loaded, and stops if `control` is
/// cancelled first.
async fn list(store: &Store, control: CancellationToken) -> Result<Vec<Task>, Stopped> {
    store.listed.set(store.listed.get() + 1);
    let mut loaded = pin!(store.loaded.cancelled());
    let mut stopped = pin!(control.cancelled());
    poll_fn(|cx| {
        if stopped.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(Stopped));
        }
        (loaded.as_mut().poll(cx)).map(|()| Ok(store.tasks.borrow().clone()))
    })
    .await
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    NotStarted,
    Completed(Result<Task, Problem>),
    Listed(Result<Vec<Task>, Stopped>),
}

/// The tasks application's host, as its embedder writes it. Its own
/// policy: a request already cancelled when its work starts starts
/// nothing; once started, listTasks stops at its wait, and completeTask,
/// which takes no token, runs through.
fn tasks<'a>(
    routes: &Routes<Todo>,
    store: &'a Store,
    name: Option<&str>,
    id: &'a str,
    control: CancellationToken,
) -> Result<impl Future<Output = Reply>, Refusal> {
    let routed = routes.route(name)?;
    Ok(async move {
        if control.is_cancelled() {
            return Reply::NotStarted;
        }
        match routed {
            Todo::Complete => Reply::Completed(complete(store, TaskId(id))),
            Todo::List => Reply::Listed(list(store, control).await),
        }
    })
}

// ---- Direct wiring, for comparison

/// An application without the table: the SDK resolves the name, and a
/// match on the key's text routes it.
fn direct<K>(
    obi: &ConformantDocument,
    name: Option<&str>,
    keyed: impl Fn(&str) -> Option<K>,
) -> Result<K, Refusal> {
    let name = name
        .filter(|name| !name.is_empty())
        .ok_or(Refusal::Missing)?;
    let operation =
        (obi.operation_identified_by(name)).ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
    keyed(operation.key()).ok_or_else(|| Refusal::Unserved(operation.key().to_owned()))
}

fn direct_docs(key: &str) -> Option<Doc> {
    match key {
        "validateDocument" | "checkDocument" => Some(Doc::Validate),
        "assessDocument" => Some(Doc::Assess),
        _ => None,
    }
}

fn direct_todo(key: &str) -> Option<Todo> {
    match key {
        "listTasks" => Some(Todo::List),
        "completeTask" => Some(Todo::Complete),
        _ => None,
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

/// `work` driven with std thread parking: its output, how often it
/// suspended, and how often it was woken. Each suspension is told to
/// `pending`, if given.
fn drive<F: Future>(work: F, pending: Option<&mpsc::Sender<()>>) -> (F::Output, usize, usize) {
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
            return (output, suspended, unpark.woken.load(Ordering::SeqCst));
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
    let (output, suspended, _) = drive(work, None);
    assert_eq!(suspended, 0, "completes when first polled");
    output
}

/// `work` driven here while one scoped helper thread, once the work has
/// suspended, does `then`. The helper is joined before this returns.
fn meanwhile<F: Future>(work: F, then: impl FnOnce() + Send) -> (F::Output, usize, usize) {
    let (pending, suspended) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            (suspended.recv_timeout(BOUND)).expect("the work suspends");
            then();
        });
        let driven = drive(work, Some(&pending));
        drop(pending);
        driven
    })
}

// ---- Comparing results

fn summary(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Unsupported(refusal) => format!("unsupported {}", refusal.declared()),
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => {
            let report = validation.report();
            let external = external.as_ref().map(Result::is_ok);
            let found = report.findings.len();
            format!(
                "{:?} {found} {external:?} {failing_examples:?}",
                report.conclusion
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

/// One lookup, two applications. In each, the two operations take and give
/// native values with nothing in common, and the served values equal the
/// direct calls'. The many-to-one supply serves both keys alike.
#[test]
fn one_lookup_serves_two_applications_whose_operations_share_no_payload() {
    let bytes = TWO_KINDS.as_bytes();
    let objects = Objects::default();
    let lenient = |_: &str| Some(&objects);
    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    let judged = |name: &str| {
        now(documents(&docs, Some(name), bytes, lenient, CancellationToken::new()).unwrap())
    };
    for name in ["validate", "validateDocument", "checkDocument"] {
        assert_eq!(
            summary(&judged(name).outcome()),
            summary(&validate(bytes)),
            "{name}"
        );
    }
    let served = judged("assess").assessed();
    let direct = now(assess(bytes, lenient, CancellationToken::new()));
    assert_eq!(tally(kinds(&served)), (Failing::default(), vec![]));
    assert_eq!(tally(kinds(&served)), tally(kinds(&direct)));
    assert_eq!(summary(&served.outcome), summary(&direct.outcome));
    assert_eq!(objects.asked.get(), 4, "two kinds, asked once per request");

    let store = store(true);
    let todo = Routes::select(TASKS, &TODO).unwrap();
    let reply = |name: &str, id: &str| {
        now(tasks(&todo, &store, Some(name), id, CancellationToken::new()).unwrap())
    };
    let done = Task {
        id: "t_1",
        done: true,
    };
    assert_eq!(
        reply("completeTask", "t_1"),
        Reply::Completed(Ok(done.clone()))
    );
    assert_eq!(
        reply("acme.tasks.listTasks", ""),
        Reply::Listed(Ok(vec![done.clone()]))
    );
    assert_eq!(complete(&store, TaskId("t_1")), Ok(done.clone()));
    assert_eq!(now(list(&store, CancellationToken::new())), Ok(vec![done]));
    assert_eq!((store.completed.get(), store.listed.get()), (2, 2));

    // The table names no operation and calls nothing.
    let source = include_str!("ac14_routes/routes.rs");
    for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
        for word in [
            "\"",
            "async",
            "Future",
            "Fn",
            "dyn",
            "macro_rules",
            "Cancellation",
        ] {
            assert!(!line.contains(word), "{line}");
        }
    }
}

/// The table and direct wiring route every name alike, in both
/// applications. They differ at setup: a key misspelt in the table is
/// refused before anything is served, and misspelt in a direct match arm
/// it silently leaves the operation unserved.
#[test]
fn the_table_routes_as_direct_wiring_does_and_refuses_drift_at_setup() {
    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    let docs_obi = admit(DOCUMENTS).unwrap();
    for name in [
        None,
        Some(""),
        Some("validate"),
        Some("validateDocument"),
        Some("checkDocument"),
        Some("assess"),
        Some("assessDocument"),
        Some("formatDocument"),
        Some("Validate"),
        Some("validate "),
        Some("listTasks"),
    ] {
        assert_eq!(
            docs.route(name),
            direct(&docs_obi, name, direct_docs),
            "{name:?}"
        );
    }
    assert_eq!(docs.route(Some("checkDocument")), Ok(Doc::Validate));
    assert_eq!(docs.route(Some("assess")), Ok(Doc::Assess));
    let unserved = Refusal::Unserved("formatDocument".into());
    assert_eq!(docs.route(Some("formatDocument")), Err(unserved));

    let todo = Routes::select(TASKS, &TODO).unwrap();
    let tasks_obi = admit(TASKS).unwrap();
    for name in [
        None,
        Some(""),
        Some("listTasks"),
        Some("acme.tasks.listTasks"),
        Some("completeTask"),
        Some("createTask"),
        Some("acme.tasks.createTask"),
        Some("notifications.send"),
        Some("listtasks"),
        Some("listTasks.http"),
        Some("httpApi"),
        Some("Task"),
        Some("assigneeNotifier"),
        Some("validate"),
    ] {
        assert_eq!(
            todo.route(name),
            direct(&tasks_obi, name, direct_todo),
            "{name:?}"
        );
    }
    assert_eq!(todo.route(Some("acme.tasks.listTasks")), Ok(Todo::List));
    let unserved = Refusal::Unserved("createTask".into());
    assert_eq!(todo.route(Some("acme.tasks.createTask")), Err(unserved));
    let unknown = Refusal::Unknown("listTasks.http".into());
    assert_eq!(todo.route(Some("listTasks.http")), Err(unknown));

    let typo = [
        ("validateDocument", Doc::Validate),
        ("assesDocument", Doc::Assess),
    ];
    let refused = Routes::select(DOCUMENTS, &typo).err();
    assert_eq!(refused, Some(Setup::NotAKey("assesDocument")));
    let drifted = |key: &str| match key {
        "validateDocument" => Some(Doc::Validate),
        "assesDocument" => Some(Doc::Assess),
        _ => None,
    };
    let unserved = Refusal::Unserved("assessDocument".into());
    assert_eq!(direct(&docs_obi, Some("assess"), drifted), Err(unserved));
}

/// Setup admits the OBI once and checks the table entry by entry: the OBI
/// first, then exact keys, then repeats. An alias is not a key, two keys
/// may share an implementation, an empty table serves nothing, and what
/// the caller does with its table afterwards changes nothing.
#[test]
fn setup_admits_once_and_refuses_misuse_in_order() {
    let v03 = &br#"{"openbindings":"0.3.0","operations":{}}"#[..];
    let unsupported = Setup::Obi(Refusal::ObiUnsupported {
        declared: "0.3.0".into(),
    });
    assert_eq!(Routes::select(v03, &DOCS).err(), Some(unsupported));
    let refused = Routes::select(DRAFT, &[("nowhere", Doc::Validate)]).err();
    assert!(matches!(
        refused,
        Some(Setup::Obi(Refusal::ObiNotConformant(_)))
    ));

    let (v, a) = (Doc::Validate, Doc::Assess);
    for (table, refused) in [
        (&[("validate", v)][..], Setup::NotAKey("validate")),
        (
            &[("assessDocument", a), ("listTasks", v)][..],
            Setup::NotAKey("listTasks"),
        ),
        (
            &[("validateDocument", v), ("validateDocument", v)][..],
            Setup::Repeated("validateDocument"),
        ),
        (
            &[
                ("validateDocument", v),
                ("assessDocument", a),
                ("validateDocument", a),
            ][..],
            Setup::Repeated("validateDocument"),
        ),
        (
            &[("Validate", v), ("checkDocument", v), ("checkDocument", v)][..],
            Setup::NotAKey("Validate"),
        ),
    ] {
        assert_eq!(Routes::select(DOCUMENTS, table).err(), Some(refused));
    }

    let none = Routes::<Doc>::select(DOCUMENTS, &[]).unwrap();
    for name in [
        "validateDocument",
        "checkDocument",
        "assess",
        "formatDocument",
    ] {
        assert!(
            matches!(none.route(Some(name)), Err(Refusal::Unserved(_))),
            "{name}"
        );
    }

    let mut table = TODO.to_vec();
    let todo = Routes::select(TASKS, &table).unwrap();
    table.clear();
    table.push(("createTask", Todo::Complete));
    for _ in 0..2 {
        let unserved = Refusal::Unserved("createTask".into());
        assert_eq!(todo.route(Some("createTask")), Err(unserved));
        assert_eq!(todo.route(Some("listTasks")), Ok(Todo::List));
    }
}

/// A refused request has no effect in either host, even when its token is
/// cancelled: authorization comes before the tasks host's own pre-start
/// check. A served operation that fails is not retried and nothing is
/// called in its place.
#[test]
fn requests_are_refused_before_any_effect_and_nothing_falls_back() {
    let bytes = TWO_KINDS.as_bytes();
    let objects = Objects::default();
    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    for (name, refusal) in [
        (None, Refusal::Missing),
        (Some(""), Refusal::Missing),
        (
            Some("formatDocument"),
            Refusal::Unserved("formatDocument".into()),
        ),
        (
            Some("completeTask"),
            Refusal::Unknown("completeTask".into()),
        ),
    ] {
        let served = documents(
            &docs,
            name,
            bytes,
            |_: &str| Some(&objects),
            CancellationToken::new(),
        );
        assert_eq!(served.err(), Some(refusal));
    }
    assert_eq!(objects.asked.get(), 0);

    let store = store(true);
    let todo = Routes::select(TASKS, &TODO).unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    for (name, refusal) in [
        (Some("createTask"), Refusal::Unserved("createTask".into())),
        (
            Some("acme.tasks.createTask"),
            Refusal::Unserved("createTask".into()),
        ),
        (
            Some("notifications.send"),
            Refusal::Unserved("notifications.send".into()),
        ),
        (Some("validate"), Refusal::Unknown("validate".into())),
    ] {
        let served = tasks(&todo, &store, name, "t_1", cancelled.clone());
        assert_eq!(served.err(), Some(refusal));
    }
    assert_eq!((store.completed.get(), store.listed.get()), (0, 0));
    assert!(!store.tasks.borrow()[0].done);

    let missing = tasks(
        &todo,
        &store,
        Some("completeTask"),
        "t_9",
        CancellationToken::new(),
    );
    assert_eq!(
        now(missing.unwrap()),
        Reply::Completed(Err(Problem::NoSuchTask))
    );
    assert_eq!((store.completed.get(), store.listed.get()), (1, 0));
}

/// Cancelled before the work starts, or dropped unpolled. The documents
/// host has no policy of its own: validateDocument judges in full, and
/// assessDocument gives `assess`'s own answer, every entry skipped and no
/// kind asked. The tasks host's own policy starts nothing.
#[test]
fn each_host_keeps_its_own_policy_before_the_work_starts() {
    let bytes = TWO_KINDS.as_bytes();
    let waits = Waits::default();
    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let supplied = |_: &str| Some(&waits);
    // `'static`: the work returned captures the name's lifetime.
    let served = |name: &'static str, control: CancellationToken| {
        documents(&docs, Some(name), bytes, supplied, control)
    };

    drop(served("assess", CancellationToken::new()).unwrap());
    assert_eq!(waits.asked.get(), 0);
    let judged = now(served("validate", cancelled.clone()).unwrap()).outcome();
    assert_eq!(summary(&judged), summary(&validate(bytes)));
    let assessed = now(served("assess", cancelled.clone()).unwrap()).assessed();
    let direct = now(assess(bytes, supplied, cancelled.clone()));
    let skipped = ["a", "b", "op.a", "op.b"]
        .map(|key| (key, SKIPPED))
        .to_vec();
    for assessed in [&assessed, &direct] {
        assert_eq!(
            tally(kinds(assessed)),
            (Failing::default(), skipped.clone())
        );
        assert_eq!(summary(&assessed.outcome), summary(&validate(bytes)));
    }
    assert_eq!((waits.asked.get(), waits.answered.get()), (0, 0));

    let store = store(true);
    let todo = Routes::select(TASKS, &TODO).unwrap();
    drop(
        tasks(
            &todo,
            &store,
            Some("completeTask"),
            "t_1",
            CancellationToken::new(),
        )
        .unwrap(),
    );
    for name in ["listTasks", "completeTask"] {
        let served = tasks(&todo, &store, Some(name), "t_1", cancelled.clone());
        assert_eq!(now(served.unwrap()), Reply::NotStarted);
    }
    assert_eq!((store.completed.get(), store.listed.get()), (0, 0));
    assert!(!store.tasks.borrow()[0].done);
}

/// Suspended work, really woken from another thread: completed by its
/// handoff, or stopped by the caller's cancel as its own implementation
/// says. Nothing is asked again, and a handoff after the stop reaches
/// nothing. Served and direct answers agree.
#[test]
fn suspended_work_is_woken_or_stopped_by_its_own_policy() {
    let bytes = TWO_KINDS.as_bytes();
    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    let (waits, direct_waits) = (Waits::default(), Waits::default());
    let release = waits.released.clone();
    let work = documents(
        &docs,
        Some("assessDocument"),
        bytes,
        |_: &str| Some(&waits),
        CancellationToken::new(),
    );
    let (served, suspended, woken) = meanwhile(work.unwrap(), move || release.cancel());
    assert!(suspended >= 1 && woken >= 1);
    let served = served.assessed();
    assert_eq!(tally(kinds(&served)), (one, vec![]));
    assert_eq!((waits.asked.get(), waits.answered.get()), (2, 2));
    let release = direct_waits.released.clone();
    let direct = assess(
        bytes,
        |_: &str| Some(&direct_waits),
        CancellationToken::new(),
    );
    let (direct, suspended, woken) = meanwhile(direct, move || release.cancel());
    assert!(suspended >= 1 && woken >= 1);
    assert_eq!(tally(kinds(&direct)), tally(kinds(&served)));

    let expected = vec![
        ("a", SDK_CANCELLED),
        ("b", SKIPPED),
        ("op.a", SDK_CANCELLED),
        ("op.b", SKIPPED),
    ];
    for through_routes in [true, false] {
        let waits = Waits::default();
        let supplied = |_: &str| Some(&waits);
        let control = CancellationToken::new();
        let caller = control.clone();
        let (assessed, suspended, woken) = if through_routes {
            let work = documents(&docs, Some("assess"), bytes, supplied, control).unwrap();
            let (judged, suspended, woken) = meanwhile(work, move || caller.cancel());
            (judged.assessed(), suspended, woken)
        } else {
            meanwhile(assess(bytes, supplied, control), move || caller.cancel())
        };
        assert!(suspended >= 1 && woken >= 1);
        assert_eq!(
            tally(kinds(&assessed)),
            (Failing::default(), expected.clone())
        );
        assert_eq!((waits.asked.get(), waits.answered.get()), (1, 0));
        waits.released.cancel();
        assert_eq!(
            waits.answered.get(),
            0,
            "the waiting call was dropped with the work"
        );
    }

    let todo = Routes::select(TASKS, &TODO).unwrap();
    let loading = store(false);
    let load = loading.loaded.clone();
    let work = tasks(
        &todo,
        &loading,
        Some("listTasks"),
        "",
        CancellationToken::new(),
    );
    let (reply, suspended, woken) = meanwhile(work.unwrap(), move || load.cancel());
    assert!(suspended >= 1);
    assert_eq!(woken, 1, "woken once, by the load");
    let open = Task {
        id: "t_1",
        done: false,
    };
    assert_eq!(reply, Reply::Listed(Ok(vec![open])));

    let stopping = store(false);
    let control = CancellationToken::new();
    let caller = control.clone();
    let work = tasks(&todo, &stopping, Some("acme.tasks.listTasks"), "", control);
    let (reply, suspended, woken) = meanwhile(work.unwrap(), move || caller.cancel());
    assert!(suspended >= 1);
    assert_eq!(woken, 1, "woken once, by the cancel");
    assert_eq!(reply, Reply::Listed(Err(Stopped)));
    stopping.loaded.cancel();
    assert_eq!((stopping.listed.get(), stopping.completed.get()), (1, 0));
}

/// Limits the table inherits rather than sets: an OBI over ob's byte limit
/// is refused at setup before its table is read, and an unknown name is
/// echoed whole in its refusal, however long.
#[test]
fn limits_are_the_obis_and_the_refusals() {
    let oversized = vec![b' '; document_limits::BYTES + 1];
    let refused = Routes::select(&oversized, &[("nowhere", Doc::Validate)]).err();
    assert!(matches!(
        refused,
        Some(Setup::Obi(Refusal::ObiNotConformant(_)))
    ));

    let docs = Routes::select(DOCUMENTS, &DOCS).unwrap();
    let long = "v".repeat(1 << 20);
    assert_eq!(docs.route(Some(&long)), Err(Refusal::Unknown(long.clone())));
    let nul = Refusal::Unknown("validate\0".into());
    assert_eq!(docs.route(Some("validate\0")), Err(nul));
}
