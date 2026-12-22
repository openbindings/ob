//! AC-14: plain `ob validate`'s count of failing kind data, taken in process
//! with ob's real built-in OpenAPI kinds, beside the actual `ob validate` on
//! the same bytes. The direct consumer is `ob_validate_host::assess_ruled`,
//! awaited on the embedder's executor. Its supply is the registry the CLI's
//! built-ins come from (`kinds::registry_with_openapi`), with a transport of
//! its own that sends nothing, as validation never sends a request; its rule
//! is the one plain validate takes, of the provider that described the kind,
//! of which only a problem counts (`BindingCheck::breaks`). Plain validate,
//! --kinds and the consumer all await ob's one walk
//! (`ob_validate::kind_data::walk`). What the consumer adds is the rule's own
//! answer, the diagnostic, as a native value; the schema-only `assess`
//! takes no rule, and its count is lower wherever a target fails.
use ob_validate::kind_data::Failing;
use ob_validate_host::{Assessed, Cause, KindData, Outcome, Undescribed, assess, assess_ruled};
use openbindings::{Conformance, ConformantDocument};
use openbindings_cli::kinds::{self, BindingCheck, Provider};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptor, KindError, KindSummary,
};
use openbindings_openapi::{Cancellation, transport::PreparedRequest};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    future::{Ready, poll_fn, ready},
    io,
    pin::{Pin, pin},
    process::{Command, Stdio},
    task::{Context, Poll},
};

/// The document under test, as the CLI is given it.
const NAME: &str = "kind.obi.json";
/// The kind ob builds in that the documents use.
const KIND: &str = "local.openapi-3.1.r3";
/// A kind ob does not build in, which nothing supplies.
const OTHER: &str = "test.unsupplied@1";

/// An OpenAPI source embedding ob's validate tests' document
/// (tests/validate.rs, `embedded`): one path, /notes.
fn api() -> Value {
    json!({"kind": KIND, "data": {"document": {
        "openapi": "3.1.0",
        "info": {"title": "Notes", "version": "1"},
        "paths": {"/notes": {"get": {"responses": {"200": {"description": "The notes"}}}}}
    }}})
}

/// The known invalid target: list.1 names a path the embedded document
/// lacks, list.0 one it holds, and list.2's source is of [OTHER].
fn invalid() -> String {
    json!({
        "openbindings": "0.2.0",
        "operations": {"list": {}},
        "sources": {"api": api(), "other": {"kind": OTHER, "data": {"root": "/"}}},
        "bindings": {
            "list.0": {"operation": "list", "source": "api",
                "data": {"path": "/notes", "method": "get"}},
            "list.1": {"operation": "list", "source": "api",
                "data": {"path": "/nowhere", "method": "get"}},
            "list.2": {"operation": "list", "source": "other", "data": {"path": "/notes"}}
        }
    })
    .to_string()
}

/// The mixed case: [invalid]'s entries, the source with-extra, whose data
/// fails the kind's source schema, and list.3, whose data fails its binding
/// schema, so no rule is asked of it. Each added key sorts last, as it is
/// added.
fn mixed() -> String {
    let mut document: Value = serde_json::from_str(&invalid()).unwrap();
    let mut extra = api();
    extra["data"]["extra"] = json!(1);
    document["sources"]["with-extra"] = extra;
    document["bindings"]["list.3"] = json!({"operation": "list", "source": "api", "data": {}});
    document.to_string()
}

/// The control: the same source, and no binding, so no target.
fn control() -> String {
    json!({"openbindings": "0.2.0", "operations": {"list": {}}, "sources": {"api": api()}})
        .to_string()
}

// ---- The actual CLI

/// What the actual `ob validate` gave.
struct Cli {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Cli {
    /// The one document's entry of `-F json`.
    fn entry(&self) -> Value {
        let report: Value = serde_json::from_str(&self.stdout).unwrap();
        let documents = report["documents"].as_array().unwrap();
        assert_eq!(documents.len(), 1);
        documents[0].clone()
    }
}

/// `ob validate kind.obi.json <args>` on `text`, in a fresh directory that
/// holds its per-user state too: no delegate, no stored credential, nothing
/// of the user's.
fn ob(text: &str, args: &[&str]) -> Cli {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::fs::write(dir.path().join(NAME), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ob"))
        .arg("validate")
        .arg(NAME)
        .args(args)
        .current_dir(dir.path())
        .env("OB_CONFIG_DIR", dir.path().join("config"))
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    Cli {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Each row of a `--kinds -F json` entry, in document order, as
/// `key: outcome`, with a no verdict's reason.
fn rows(entry: &Value) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    (entry["kinds"].as_array().unwrap().iter())
        .map(|row| {
            let (key, outcome) = (text(&row["key"]), text(&row["outcome"]));
            match row.get("reason") {
                Some(reason) => format!("{key}: {outcome} ({})", text(reason)),
                None => format!("{key}: {outcome}"),
            }
        })
        .collect()
}

/// The entry each finding line of text `--kinds` locates, in the order
/// printed, once for each run of lines about one entry.
fn located(stdout: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for line in stdout.lines().filter(|line| line.starts_with(NAME)) {
        let Some((_, pointer)) = line.rsplit_once(" (at ") else {
            continue;
        };
        let key = pointer.trim_end_matches(')').split('/').nth(2).unwrap();
        if keys.last().map(String::as_str) != Some(key) {
            keys.push(key.to_owned());
        }
    }
    keys
}

// ---- The direct consumer

/// The transport of the consumer's supply, which describes and checks, and
/// so sends nothing.
async fn unsent(_: PreparedRequest, _: Cancellation) -> openbindings_openapi::Outcome {
    unreachable!("a description or a check sends nothing")
}

/// `work` on the embedder's executor.
fn awaited<F: Future>(work: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(work)
}

/// Plain validate's rule, as its count takes it: the check of the provider
/// that described the binding's kind, of which only a problem counts. Each
/// answer is kept in `checked`, in the order asked: the diagnostic the
/// embedder has.
fn ruled(
    checked: &RefCell<Vec<(String, BindingCheck)>>,
    provider: &Provider,
    doc: &ConformantDocument,
    key: &str,
) -> bool {
    let check = provider.check_binding(doc, key);
    let broken = check.breaks();
    checked.borrow_mut().push((key.to_owned(), check));
    broken
}

/// The direct consumer on `text`, each kind supplied by the provider the
/// CLI's registry selects for it, and the rule's answers.
fn consumed(
    text: &str,
    control: CancellationToken,
) -> (Assessed<io::Error>, Vec<(String, BindingCheck)>) {
    let registry = kinds::registry_with_openapi(unsent);
    let checked = RefCell::new(Vec::new());
    let rule = |provider: &Provider, doc: &ConformantDocument, key: &str| {
        ruled(&checked, provider, doc, key)
    };
    let supplied = |kind: &str| registry.get(kind);
    let assessed = awaited(assess_ruled(text.as_bytes(), supplied, rule, control));
    (assessed, checked.into_inner())
}

/// A conformant document's kind data.
fn kind_data(assessed: &Assessed<io::Error>) -> &KindData<io::Error> {
    let Outcome::Judged { validation, .. } = &assessed.outcome else {
        panic!("a judged document expected");
    };
    assert_eq!(validation.report().conclusion, Conformance::Conformant);
    (assessed.kind_data.as_ref()).expect("a conformant document's kind data")
}

/// Each entry the count left unassessed, in document order, as `key: cause`.
fn causes(data: &KindData<io::Error>) -> Vec<String> {
    (data.unassessed.iter())
        .map(|unassessed| {
            let cause = match &unassessed.cause {
                Cause::Undescribed(why) => match &**why {
                    Undescribed::Unsupplied => "unsupplied",
                    Undescribed::Unaskable(_) => "unaskable",
                    Undescribed::Refused(KindError::Cancelled) => "refused: cancelled",
                    Undescribed::Refused(_) => "refused",
                    Undescribed::Unprepared(_) => "unprepared",
                },
                Cause::Undecided(_) => "undecided",
                Cause::Cancelled => "cancelled",
            };
            format!("{}: {cause}", unassessed.entry.key())
        })
        .collect()
}

// ---- Equivalence

/// The known invalid target. Plain validate counts it and warns of it, and
/// --kinds lists its diagnostic. The consumer gives the same count, leaves
/// unassessed exactly the entries --kinds gives no verdict for want of a
/// supplier, and holds the kind's diagnostic as the CLI shows it: its code,
/// message and place. Without the rule, the default, the count is the
/// schema-only one.
#[test]
fn a_known_invalid_target_fails_alike_at_the_cli_and_in_process() {
    let text = invalid();
    let plain = ob(&text, &["-F", "json"]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    let entry = plain.entry();
    assert_eq!(entry["conclusion"], "conformant");
    assert_eq!(entry["failingKindData"], 1, "{entry}");
    let warned: Vec<_> = (plain.stderr.lines())
        .filter(|line| line.contains("kind's check"))
        .collect();
    assert_eq!(warned.len(), 1, "{}", plain.stderr);
    assert!(
        warned[0].starts_with("warning: the data of 1 binding fails its kind's check; "),
        "{}",
        plain.stderr
    );
    let listed = ob(&text, &["--kinds", "-F", "json"]);
    assert_eq!(listed.code, 1, "{}", listed.stderr);
    let report = listed.entry();
    assert_eq!(
        rows(&report),
        [
            "api: satisfies",
            "other: no-verdict (kind-unsupported)",
            "list.0: satisfies",
            "list.1: fails",
            "list.2: no-verdict (kind-unsupported)"
        ]
    );
    let shown = report["kinds"][3]["problems"].as_array().unwrap();
    assert_eq!(shown.len(), 1, "{report}");

    let (assessed, checked) = consumed(&text, CancellationToken::new());
    let data = kind_data(&assessed);
    let one = Failing {
        sources: 0,
        bindings: 1,
    };
    assert_eq!(data.failing, one);
    assert_eq!(entry["failingKindData"], one.sources + one.bindings);
    assert_eq!(causes(data), ["other: unsupplied", "list.2: unsupplied"]);
    // Asked once of each binding its kind's schema accepts, in order.
    let [
        (met, BindingCheck::Met),
        (broken, BindingCheck::Problem(problem)),
    ] = &checked[..]
    else {
        panic!("{checked:?}");
    };
    assert_eq!([met, broken], ["list.0", "list.1"]);
    // The real diagnostic, the same on both sides.
    assert_eq!(
        (problem.at(), problem.message()),
        (
            "/path",
            "the embedded OpenAPI document has no path /nowhere"
        )
    );
    assert_eq!(shown[0]["message"], problem.message());
    assert_eq!(shown[0]["code"], problem.code.as_str());
    let pointer = format!("/bindings/list.1/data{}", problem.at());
    assert_eq!(shown[0]["location"]["pointer"], pointer);
    let terminal = ob(&text, &["--kinds"]);
    assert_eq!(terminal.code, 1, "{}", terminal.stderr);
    let line = format!(
        ": {KIND}: binding data: {} (at {pointer})",
        problem.message()
    );
    assert!(
        (terminal.stdout.lines()).any(|l| l.starts_with(NAME) && l.ends_with(&line)),
        "{}",
        terminal.stdout
    );

    // The default carries no rule: the same entries unassessed, and the
    // target holds.
    let registry = kinds::registry_with_openapi(unsent);
    let supplied = |kind: &str| registry.get(kind);
    let schema_only = awaited(assess(text.as_bytes(), supplied, CancellationToken::new()));
    let data = kind_data(&schema_only);
    assert_eq!(data.failing, Failing::default());
    assert_eq!(causes(data), ["other: unsupplied", "list.2: unsupplied"]);
}

/// The control, with no target: neither counts anything or diagnoses
/// anything, and every entry is judged, so 0 is "nothing fails".
#[test]
fn with_no_target_neither_counts_nor_diagnoses_anything() {
    let text = control();
    let plain = ob(&text, &["-F", "json"]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    let entry = plain.entry();
    assert_eq!(entry["failingKindData"], 0, "{entry}");
    assert!(!plain.stderr.contains("kind's check"), "{}", plain.stderr);
    let listed = ob(&text, &["--kinds", "-F", "json"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert_eq!(rows(&listed.entry()), ["api: satisfies"]);

    let (assessed, checked) = consumed(&text, CancellationToken::new());
    let data = kind_data(&assessed);
    assert_eq!(data.failing, Failing::default());
    assert_eq!(entry["failingKindData"], 0);
    assert!(data.unassessed.is_empty(), "every entry judged");
    assert!(checked.is_empty(), "no binding, so no rule asked");
}

/// The mixed case. One walk gives plain validate's count, --kinds' rows and
/// lines and the consumer's count, so they agree entry by entry: with-extra
/// fails the source schema, list.1 the target rule and list.3 the binding
/// schema, and other and list.2 have no verdict. --kinds words them in
/// document order, sources first, each no verdict and failure where its
/// entry falls. The rule is not asked of list.3. The schema-only count
/// leaves out list.1 alone: neither 0 nor ob's count. The real-target count
/// is ob's.
#[test]
fn a_mixed_document_is_one_walk_at_the_cli_and_in_process() {
    let text = mixed();
    let plain = ob(&text, &["-F", "json"]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert_eq!(plain.entry()["failingKindData"], 3, "{}", plain.stdout);
    let warning = "warning: the data of 1 source and 2 bindings fails their kinds' checks; ";
    assert!(
        (plain.stderr.lines()).any(|line| line.starts_with(warning)),
        "{}",
        plain.stderr
    );
    let listed = ob(&text, &["--kinds", "-F", "json"]);
    assert_eq!(listed.code, 1, "{}", listed.stderr);
    let report = listed.entry();
    assert_eq!(
        rows(&report),
        [
            "api: satisfies",
            "other: no-verdict (kind-unsupported)",
            "with-extra: fails",
            "list.0: satisfies",
            "list.1: fails",
            "list.2: no-verdict (kind-unsupported)",
            "list.3: fails"
        ]
    );
    for failing in [2, 6] {
        let problems = report["kinds"][failing]["problems"].as_array().unwrap();
        assert!(!problems.is_empty(), "{report}");
    }
    let terminal = ob(&text, &["--kinds"]);
    assert_eq!(terminal.code, 1, "{}", terminal.stderr);
    assert_eq!(
        located(&terminal.stdout),
        ["other", "with-extra", "list.1", "list.2", "list.3"],
        "{}",
        terminal.stdout
    );
    let summary = "of 3 sources and 4 bindings, 3 fail their kinds' checks; 2 without a verdict";
    assert!(
        (terminal.stdout.lines().last()).is_some_and(|line| line.contains(summary)),
        "{}",
        terminal.stdout
    );

    let (assessed, checked) = consumed(&text, CancellationToken::new());
    let real_target = kind_data(&assessed);
    let three = Failing {
        sources: 1,
        bindings: 2,
    };
    assert_eq!(real_target.failing, three);
    assert_eq!(
        plain.entry()["failingKindData"],
        three.sources + three.bindings
    );
    assert_eq!(
        causes(real_target),
        ["other: unsupplied", "list.2: unsupplied"]
    );
    let asked: Vec<&str> = checked.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(asked, ["list.0", "list.1"], "{checked:?}");

    let registry = kinds::registry_with_openapi(unsent);
    let supplied = |kind: &str| registry.get(kind);
    let schema_only = awaited(assess(text.as_bytes(), supplied, CancellationToken::new()));
    let schema_only = kind_data(&schema_only);
    let two = Failing {
        sources: 1,
        bindings: 1,
    };
    assert_eq!(schema_only.failing, two);
    assert_eq!(causes(schema_only), causes(real_target));
}

// ---- Asynchronous work and the caller's token

/// Pending once, its task woken at once, then ready.
struct Suspend(bool);

impl Future for Suspend {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, task: &mut Context<'_>) -> Poll<()> {
        if std::mem::take(&mut self.0) {
            task.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(())
    }
}

/// ob's built-in provider of [KIND], whose description reaches the count
/// only after the work has suspended once, as an implementation that answers
/// later does. Its schemas and its rule are the provider's own. It counts
/// how often it is asked, and how often it went on to answer.
struct Later {
    provider: Provider,
    asked: Cell<usize>,
    answered: Cell<usize>,
}

impl KindDescriptor for Later {
    type Error = io::Error;
    type List<'a>
        = Ready<io::Result<Vec<KindSummary>>>
    where
        Self: 'a;
    type Describe<'a>
        = Pin<Box<dyn Future<Output = io::Result<KindDescription>> + 'a>>
    where
        Self: 'a;

    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }

    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        control: CancellationToken,
    ) -> Self::Describe<'_> {
        self.asked.set(self.asked.get() + 1);
        Box::pin(async move {
            Suspend(true).await;
            self.answered.set(self.answered.get() + 1);
            (self.provider.descriptor())
                .handle_describe_kind(request, control)
                .await
        })
    }
}

/// The real kinds, answering later: the consumer's work suspends there and
/// is woken, and then counts as it does when they answer at once. A cancel
/// while it waits ends the kind's call as the SDK ends it, every later kind
/// unasked, and nothing is judged or put to the rule; the answer is never
/// taken. Cancelled before, nothing is asked. The CLI takes no caller's
/// token, so on the same bytes it counts as before.
#[test]
fn the_count_is_awaited_and_a_cancel_while_it_waits_ends_it_there() {
    let text = invalid();
    let (at_once, at_once_checked) = consumed(&text, CancellationToken::new());
    let registry = kinds::registry_with_openapi(unsent);
    for cancels in [false, true] {
        let later = Later {
            provider: registry.get(KIND).unwrap().clone(),
            asked: Cell::new(0),
            answered: Cell::new(0),
        };
        let checked = RefCell::new(Vec::new());
        let control = CancellationToken::new();
        let (suspended, assessed) = awaited(async {
            let mut work = pin!(assess_ruled(
                text.as_bytes(),
                |kind: &str| (kind == KIND).then_some(&later),
                |by: &Later, doc: &ConformantDocument, key: &str| {
                    ruled(&checked, &by.provider, doc, key)
                },
                control.clone(),
            ));
            let suspended =
                poll_fn(|task| Poll::Ready(work.as_mut().poll(task).is_pending())).await;
            if cancels {
                control.cancel();
            }
            (suspended, work.await)
        });
        let case = format!("cancels: {cancels}");
        assert!(suspended, "{case}: waiting on the kind's description");
        let data = kind_data(&assessed);
        if cancels {
            assert_eq!((later.asked.get(), later.answered.get()), (1, 0), "{case}");
            assert_eq!(data.failing, Failing::default());
            assert_eq!(
                causes(data),
                [
                    "api: refused: cancelled",
                    "other: cancelled",
                    "list.0: refused: cancelled",
                    "list.1: refused: cancelled",
                    "list.2: cancelled"
                ]
            );
            assert!(checked.borrow().is_empty(), "{case}: no rule asked");
        } else {
            assert_eq!((later.asked.get(), later.answered.get()), (1, 1), "{case}");
            let expected = kind_data(&at_once);
            assert_eq!(data.failing, expected.failing);
            assert_eq!(causes(data), causes(expected));
            assert_eq!(*checked.borrow(), at_once_checked);
        }
    }

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let (assessed, checked) = consumed(&text, cancelled);
    let data = kind_data(&assessed);
    assert_eq!(data.failing, Failing::default());
    assert_eq!(
        causes(data),
        ["api", "other", "list.0", "list.1", "list.2"].map(|key| format!("{key}: cancelled"))
    );
    assert!(checked.is_empty());

    assert_eq!(ob(&text, &["-F", "json"]).entry()["failingKindData"], 1);
}
