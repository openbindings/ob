//! PD-8 trial, not an API: the cross-install proof that `ACTORS.md` lists as
//! missing. `pair.obi.json` and `second.obi.json` are registered in one state under
//! two names. But for the last two tests, each comparison and run is of a text ob copies
//! back.
//!
//! Two hosts take part, and neither does the other's work:
//!
//! - the built ob, a process of its own, stores, refreshes and copies the texts. It
//!   has no provider of their graph's kind, so its own call of either name fails;
//! - this test process compares the copies through `ob_compat_host`, and invokes
//!   them through the SDK with the pair runner. It chooses the suppliers.
//!
//! Neither document has a dependency on `countAfterSort`, so [serves] adds one, in
//! memory, to the declaring side of its comparison. The runs get the copies as they
//! are. The grant of a word counter is there only because admission needs one.
//!
//! With the first line counted, the two texts can answer only 1 or 3 here, so once
//! `mine` has the second its runs cannot be told from those of `other`. [third] makes
//! one more text for `mine`, in memory, which answers 4. Outside the last four tests,
//! every run that answers has the same three suppliers linked, each for an operation of
//! its own, so what an answer and its calls turn on is the copy alone.
//!
//! The suppliers' own documents are compared too, by [offers], with the dependencies
//! that the copies declare. That links and runs nothing, and no run asks for it.
//!
//! The last four tests differ. In the first, one runner with two links is kept for
//! successive copies. In the next, two links for one operation make the answer turn on
//! their order. In the third, it turns on the key that one counter is linked under. In
//! the last, a linked counter fails a call, and its runner is kept for one more.
#![cfg(ob_runtime_trial)]
#[path = "pair_graph/runner.rs"]
mod runner;
// The other hosts of these suppliers use the rest of them.
#[allow(dead_code)]
#[path = "pair_ordinary/shared.rs"]
mod shared;

use ob_compat::dependency::Serving;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, InvocationError, ProviderIo,
};
use openbindings_schema_comparison::{Comparison, ComparisonFailure, Verdict};
use runner::{End, FAILED, Link, Runner, UNLINKED, exact, invoke, plain};
use serde_json::{Value, json};
use shared::{CASES, Leaf, Memory, TEXT, answers_sorted, counts_first};
use std::{
    cell::RefCell,
    fs,
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
};

const PAIR: &str = include_str!("pair.obi.json");
const SECOND: &str = include_str!("second.obi.json");
const GRANTS: &str =
    r#"{"expose":[{"name":"count","operation":"countAfterSort","native":"text.count-words"}]}"#;
const ENTRY: &str = "countAfterSort";
const ENTRY_BINDING: &str = "countAfterSort.graph";
/// The dependency that [serves] adds.
const WHOLE: &str = "whole";
/// What the sorter answers for [TEXT].
const SORTED: &str = CASES[0].sorted;
/// The operation that [third] adds, and that neither of the pair names.
const COUNT_ALL: &str = "countAll";

/// The publisher's third text: `pair.obi.json` with an operation added and its
/// `counter` made a dependency on that. The other operations keep their schemas and
/// the graph is as it was. The prose says what is now counted.
fn third() -> String {
    let mut text: Value = serde_json::from_str(PAIR).unwrap();
    text["name"] = json!("Synthetic sort and count, every line");
    text["description"] = json!(
        "A descriptive authoring example for the provisional PD-8 graph trial. Its two dependencies are for a host to link, and it names no application, group or native. Its answer counts every line of the sorted text. Nothing dispatches its graph."
    );
    text["operations"][ENTRY]["description"] = json!(
        "Count the words of every line of a text, once it is sorted. Despite what other texts say of this operation's key, the count is not of the first line alone."
    );
    text["operations"][COUNT_ALL] = json!({
        "description": "Count the words of every line of a text.",
        "input": {"$ref": "#/schemas/Text"},
        "output": {"$ref": "#/schemas/Words"},
    });
    text["dependencies"]["counter"]["operation"] = json!(COUNT_ALL);
    format!("{text:#}\n")
}

// ---- The first host: the built ob

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    trace: String,
}

/// One run of the built ob, with no setting to read and no network to ask.
fn ob(dir: &Path, args: &[&str]) -> Run {
    let trace = dir.join("trace");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .current_dir(dir)
        .args(["--groups-trial", "state"])
        .args(args)
        .env("NO_COLOR", "1")
        .env("OB_GROUPS_TRIAL_TRACE", &trace)
        .stdin(Stdio::null());
    for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
        command.env(home, dir.join("absent"));
    }
    for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(proxy, "http://127.0.0.1:1");
    }
    let run = command.output().unwrap();
    let steps = fs::read_to_string(&trace).unwrap();
    fs::remove_file(&trace).unwrap();
    Run {
        code: run.status.code(),
        out: String::from_utf8(run.stdout).unwrap(),
        err: String::from_utf8(run.stderr).unwrap(),
        trace: steps,
    }
}

#[track_caller]
fn toolkit(dir: &Path, words: &[&str], said: &str) {
    let run = ob(dir, &[&["--", "toolkit"], words].concat());
    let seen = (run.code, &*run.out, &*run.err);
    assert_eq!(seen, (Some(0), said, ""), "{words:?}");
}

/// A new state with the pair as `mine` and the second as `other`. The third text is
/// a file beside it, not registered.
fn installed() -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    for (file, text) in [("pair", PAIR), ("second", SECOND), ("grants", GRANTS)] {
        fs::write(dir.path().join(file), text).unwrap();
    }
    fs::write(dir.path().join("third"), third()).unwrap();
    for (name, file) in [("mine", "pair"), ("other", "second")] {
        let said = format!("registered {name} at revision 1\n");
        toolkit(dir.path(), &["register", name, file, "grants"], &said);
    }
    dir
}

/// The name, revision and OBI digest of each registration.
fn listed(dir: &Path) -> Vec<Vec<String>> {
    let run = ob(dir, &["--", "toolkit", "list"]);
    assert_eq!((run.code, &*run.err), (Some(0), ""));
    let fields = |line: &str| line.split('\t').map(str::to_owned).collect();
    run.out.lines().map(fields).collect()
}

/// The OBI that ob gives back for `name`, once the whole copy is found to be this
/// revision of `text` exactly.
#[track_caller]
fn copied(dir: &Path, name: &str, revision: u64, text: &str) -> String {
    let run = ob(dir, &["--copy", name]);
    let seen = (run.code, &*run.err, &*run.trace);
    assert_eq!(seen, (Some(0), "", ""), "{name}");
    let copy: Value = serde_json::from_str(&run.out).unwrap();
    let expected = json!({"name": name, "revision": revision, "obi": text, "grants": GRANTS});
    assert_eq!(copy, expected);
    copy["obi"].as_str().unwrap().to_owned()
}

// ---- The second host: this process

/// The slot's verdict, or nothing where it was not compared.
fn slot(slot: Option<&Result<Comparison, ComparisonFailure>>) -> Option<Verdict> {
    slot.map(|ran| ran.as_ref().expect("the comparison ran").verdict())
}

/// `candidate` serves a dependency on the contract's [ENTRY], both slots compared.
#[track_caller]
fn serves(candidate: &str, contract: &str) {
    let mut declaring: Value = serde_json::from_str(contract).unwrap();
    declaring["dependencies"][WHOLE] = json!({"operation": ENTRY});
    let declaring = declaring.to_string();
    let checked = ob_compat_host::answer(candidate.as_bytes(), declaring.as_bytes(), WHOLE)
        .expect("both documents admitted, the dependency declared and the check made");
    let records: Vec<_> = (checked.interface().operations().iter())
        .map(|record| {
            let slots = [slot(record.input()), slot(record.output())];
            (record.provided(), slots)
        })
        .collect();
    assert_eq!(records, [(Some(ENTRY), [Some(Verdict::Compatible); 2])]);
    assert_eq!(checked.answer(), Serving::Serves);
}

/// The supplier's own document, as [link] gives it to the runner, is checked for the
/// copy's declared dependency `key`, on `operation`. The supplier states no schema, so
/// under the same name neither slot is compared: `Serves` then rests on the name and
/// a binding of an accepted kind. Under another name nothing corresponds.
#[track_caller]
fn offers(leaf: &Leaf, copy: &str, key: &str, operation: &str) {
    let text = leaf.document.value().text().to_string();
    let stated: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(stated["operations"], json!({(leaf.operation): {}}));

    let checked = ob_compat_host::answer(text.as_bytes(), copy.as_bytes(), key)
        .expect("both documents admitted, the dependency declared and the check made");
    let case = format!("{} for {key}", leaf.operation);
    if leaf.operation != operation {
        assert!(checked.candidates().is_empty(), "{case}");
        assert_eq!(checked.answer(), Serving::Cannot, "{case}");
        return;
    }
    let records: Vec<_> = (checked.interface().operations().iter())
        .map(|record| {
            let slots = [slot(record.input()), slot(record.output())];
            (record.provided(), slots)
        })
        .collect();
    assert_eq!(records, [(Some(operation), [None::<Verdict>; 2])], "{case}");
    assert_eq!(checked.answer(), Serving::Serves, "{case}");
}

fn link(contract: &'static str, leaf: &Leaf, answer: fn(&str) -> Value) -> Link<Memory> {
    Link {
        contract,
        document: leaf.document.clone(),
        operation: leaf.operation,
        provider: Memory {
            answer,
            received: leaf.received.clone(),
        },
    }
}

fn counts_all(text: &str) -> Value {
    json!({"words": text.split_whitespace().count()})
}

/// The counter of every line: the counter's document with its operation renamed to
/// [COUNT_ALL], and a record of its own. [ends] links it for [COUNT_ALL], the two-link
/// test for `countFirst`, and the test after that for each in turn. All of them give
/// [link] its answer, [counts_all].
fn total_counter() -> Leaf {
    let mut leaf = Leaf::counter();
    let text = leaf.document.value().text().to_string();
    let text = text.replace(leaf.operation, COUNT_ALL);
    let validation = openbindings::validate_document(text).expect("an OpenBindings 0.2 text");
    leaf.document = validation.conformant().expect("a conformant document");
    leaf.operation = COUNT_ALL;
    leaf
}

/// One run of the copy on [TEXT] ends in this count, as [ends] has it, with `counted`
/// given to the counter of first lines and nothing to the counter of every line.
async fn counts(name: &str, copy: &str, words: u64, counted: &str) {
    ends(name, copy, words, &[counted], &[]).await;
}

/// The same for the third text: 4, with the sorted text given to the counter of every
/// line and nothing to the counter of first lines.
async fn counts_every_line(name: &str, copy: &str) {
    ends(name, copy, 4, &[], &[SORTED]).await;
}

/// One run of the copy on [TEXT], over new suppliers, ends in this count. The sorter
/// is given the caller's text, and the counters of first lines and of every line are
/// given `first` and `all`. All three are linked, whichever text the copy has.
async fn ends(name: &str, copy: &str, words: u64, first: &[&str], all: &[&str]) {
    let (sorter, counter) = (Leaf::sorter(answers_sorted), Leaf::counter());
    let total = total_counter();
    let links = vec![
        link("sortLines", &sorter, answers_sorted),
        link("countFirst", &counter, counts_first),
        link(COUNT_ALL, &total, counts_all),
    ];
    let validation = openbindings::validate_document(copy).expect("an OpenBindings 0.2 text");
    let document = validation.conformant().expect("a conformant document");
    let ran = invoke(&Runner { links }, document, ENTRY, &json!({"text": TEXT})).await;
    println!("{name}: {ran:?}");
    assert_eq!(ran.end, End::Answer(json!({"words": words})), "{name}");
    assert_eq!(ran.bindings, [ENTRY_BINDING], "{name}");
    assert_eq!(sorter.take(), [TEXT], "{name}: the sorter");
    assert_eq!(counter.take(), first, "{name}: the counter of first lines");
    assert_eq!(total.take(), all, "{name}: the counter of every line");
}

// ---- Evidence

/// The installed copies serve each other and answer the same text 1 and 3. Then
/// `mine` is refreshed with the text that `other` has, and answers 3. `other` keeps
/// its revision, its stored bytes and its answer.
#[tokio::test]
async fn installed_copies_serve_each_other_and_a_refresh_changes_one_answer() {
    let dir = installed();
    let at = dir.path();
    let before = listed(at);
    assert_eq!(before.len(), 2, "{before:?}");
    assert_eq!(before[0][..2], ["mine", "revision 1"]);
    assert_eq!(before[1][..2], ["other", "revision 1"]);
    assert_ne!(before[0][2], before[1][2], "one digest for two texts");

    let mine = copied(at, "mine", 1, PAIR);
    let other = copied(at, "other", 1, SECOND);
    serves(&mine, &other);
    serves(&other, &mine);
    counts("mine, revision 1", &mine, 1, SORTED).await;
    counts("other, revision 1", &other, 3, TEXT).await;

    let neighbor = || fs::read(at.join("state/other.group.json")).unwrap();
    let kept = neighbor();
    let refresh = ["refresh", "mine", "1", "second", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 2\n");
    assert!(neighbor() == kept, "the registration of other changed");
    let after = listed(at);
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(after[0][..2], ["mine", "revision 2"]);
    assert_eq!(after[0][2], before[1][2], "mine lacks the text of other");
    assert_eq!(after[1], before[1]);

    let mine = copied(at, "mine", 2, SECOND);
    let other = copied(at, "other", 1, SECOND);
    counts("mine, revision 2", &mine, 3, TEXT).await;
    counts("other, still revision 1", &other, 3, TEXT).await;
}

/// `mine` is refreshed twice, with the second text and then with the third, and then
/// `other` is removed. Each comparison and run is of a copy made after the change
/// before it. The two names serve each other and answer 4 and 3, so neither run can
/// be of the other's text, and 4 is the answer of neither of the pair.
#[tokio::test]
async fn a_third_text_tells_the_copies_apart_after_a_refresh_and_a_removal() {
    let text = third();
    let pair: Value = serde_json::from_str(PAIR).unwrap();
    let edited: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(edited["schemas"], pair["schemas"]);
    assert_eq!(edited["bindings"], pair["bindings"]);
    for operation in ["sortLines", "countFirst", ENTRY] {
        for slot in ["input", "output"] {
            let stated = &pair["operations"][operation][slot];
            assert!(stated.is_object(), "{operation} {slot}");
            let kept = &edited["operations"][operation][slot];
            assert_eq!(kept, stated, "{operation} {slot}");
        }
    }

    let dir = installed();
    let at = dir.path();
    let stored = |name: &str| fs::read(at.join(format!("state/{name}.group.json"))).unwrap();
    let before = listed(at);
    let neighbor = stored("other");
    let refresh = ["refresh", "mine", "1", "second", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 2\n");
    let refresh = ["refresh", "mine", "2", "third", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 3\n");
    assert!(
        stored("other") == neighbor,
        "the registration of other changed"
    );
    let after = listed(at);
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(after[0][..2], ["mine", "revision 3"]);
    let new = before.iter().all(|row| row[2] != after[0][2]);
    assert!(new, "mine has a digest of the pair: {after:?}");
    assert_eq!(after[1], before[1]);

    let mine = copied(at, "mine", 3, &text);
    let other = copied(at, "other", 1, SECOND);
    serves(&mine, &other);
    serves(&other, &mine);
    counts_every_line("mine, revision 3", &mine).await;
    counts("other, revision 1 beside it", &other, 3, TEXT).await;

    let kept = stored("mine");
    toolkit(at, &["remove", "other"], "removed other\n");
    assert!(stored("mine") == kept, "the registration of mine changed");
    assert_eq!(listed(at), after[..1]);
    let gone = ob(at, &["--copy", "other"]);
    assert_eq!((gone.code, &*gone.out), (Some(2), ""), "{}", gone.err);
    let why = "no group is registered as other";
    assert!(gone.err.contains(why), "{}", gone.err);
    let mine = copied(at, "mine", 3, &text);
    counts_every_line("mine, with other removed", &mine).await;
}

/// Each supplier that [ends] links, against each dependency that the installed copies
/// declare: both of the pair, then `mine` refreshed with the third text. The copies
/// state both slots and the suppliers neither, so no schema of a supplier is found
/// compatible here, or incompatible. Which supplier a run uses is the runner's links'
/// to say, and not this check's.
#[test]
fn the_suppliers_serve_the_installed_dependencies_with_no_schema_compared() {
    let dir = installed();
    let at = dir.path();
    let mine = copied(at, "mine", 1, PAIR);
    let other = copied(at, "other", 1, SECOND);
    let refresh = ["refresh", "mine", "1", "third", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 2\n");
    let refreshed = copied(at, "mine", 2, &third());

    let suppliers = [
        Leaf::sorter(answers_sorted),
        Leaf::counter(),
        total_counter(),
    ];
    for (copy, counted) in [
        (&mine, "countFirst"),
        (&other, "countFirst"),
        (&refreshed, COUNT_ALL),
    ] {
        let declaring: Value = serde_json::from_str(copy).unwrap();
        for (key, operation) in [("sorter", "sortLines"), ("counter", counted)] {
            let declared = &declaring["dependencies"][key];
            assert_eq!(declared, &json!({"operation": operation}));
            for slot in ["input", "output"] {
                let stated = &declaring["operations"][operation][slot];
                assert!(stated.is_object(), "{operation} {slot}");
            }
            for supplier in &suppliers {
                offers(supplier, copy, key, operation);
            }
        }
    }
}

/// ob's own call of `name` selects no binding, and does not run the word counter
/// granted to it instead. The code is the evidence for the first. For the second, an
/// entered native would add a line to the trace, where `granted` is written before
/// the call and `selected` only for one that is answered.
#[track_caller]
fn ob_runs_nothing(dir: &Path, name: &str, revision: u64) {
    let run = ob(dir, &["--json-input", "--", name, "count", "input"]);
    assert_eq!((run.code, &*run.out), (Some(2), ""), "{}", run.err);
    let failed = format!("{name} count did not complete (ERR_BINDING_NOT_FOUND)");
    assert!(run.err.contains(&failed), "{}", run.err);
    let (called, rest) = run.trace.split_once('\n').unwrap();
    let route = format!("called\t{name}\trevision {revision}\t{ENTRY}\ttext.count-words\t");
    assert!(called.starts_with(&route), "{called}");
    assert_eq!(rest, "granted\tob:runtime-trial runtime count-words -\n");
}

/// The counts above are not ob's, of the pair or of the third text.
#[test]
fn ob_itself_runs_neither_installed_graph() {
    let dir = installed();
    let at = dir.path();
    let input = json!({"text": TEXT}).to_string();
    fs::write(at.join("input"), input).unwrap();
    for name in ["mine", "other"] {
        ob_runs_nothing(at, name, 1);
    }
    let refresh = ["refresh", "mine", "1", "third", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 2\n");
    ob_runs_nothing(at, "mine", 2);
    ob_runs_nothing(at, "other", 1);
}

/// The installed third text with no supplier of [COUNT_ALL] stops as its links are
/// checked, at the step that needs one. The sorter of the step before is not called,
/// and nor is the counter of first lines, which is linked and which the pair's
/// `counter` would have used. The control is the same copy with the supplier added.
#[tokio::test]
async fn an_installed_third_text_without_its_new_supplier_stops_before_any_call() {
    let dir = installed();
    let at = dir.path();
    let refresh = ["refresh", "mine", "1", "third", "grants"];
    toolkit(at, &refresh, "refreshed mine to revision 2\n");
    let mine = copied(at, "mine", 2, &third());

    let (sorter, counter) = (Leaf::sorter(answers_sorted), Leaf::counter());
    let links = vec![
        link("sortLines", &sorter, answers_sorted),
        link("countFirst", &counter, counts_first),
    ];
    let validation = openbindings::validate_document(&*mine).expect("an OpenBindings 0.2 text");
    let document = validation.conformant().expect("a conformant document");
    let ran = invoke(&Runner { links }, document, ENTRY, &json!({"text": TEXT})).await;
    let unlinked = End::Stop {
        code: UNLINKED.to_owned(),
        data: Some(json!({"step": "count", "dependency": "counter"})),
    };
    assert_eq!(ran.end, unlinked);
    assert!(sorter.take().is_empty(), "the sorter was called");
    assert!(
        counter.take().is_empty(),
        "countFirst stood in for countAll"
    );

    counts_every_line("mine, with countAll supplied", &mine).await;
}

/// Trial characterization only: what one runner does when it is kept while the installed
/// text changes. It does not say whether a host should keep its links.
///
/// The runner, its two links and their suppliers are made once, before the first copy.
/// `mine` is then run at each of its three revisions, and `other` last. The runner is
/// told of no refresh. The third text's `counter` is on `countAll`, which no link has as
/// its key, so that run stops. The run of `other` after it shows that the same runner
/// still answers. Each supplier's record is taken after each run. An empty one shows
/// that the supplier read no valid input, not that no attempt to call it was made.
#[tokio::test]
async fn one_runner_and_its_links_are_kept_over_successive_installed_texts() {
    let dir = installed();
    let at = dir.path();
    let (sorter, counter) = (Leaf::sorter(answers_sorted), Leaf::counter());
    let runner = Runner {
        links: vec![
            link("sortLines", &sorter, answers_sorted),
            link("countFirst", &counter, counts_first),
        ],
    };

    let last = third();
    let answer = |words: u64| End::Answer(json!({"words": words}));
    let unlinked = End::Stop {
        code: UNLINKED.to_owned(),
        data: Some(json!({"step": "count", "dependency": "counter"})),
    };
    for (name, revision, file, text, end, sorted, counted) in [
        ("mine", 1, "pair", PAIR, answer(1), vec![TEXT], vec![SORTED]),
        (
            "mine",
            2,
            "second",
            SECOND,
            answer(3),
            vec![TEXT],
            vec![TEXT],
        ),
        ("mine", 3, "third", &*last, unlinked, vec![], vec![]),
        (
            "other",
            1,
            "second",
            SECOND,
            answer(3),
            vec![TEXT],
            vec![TEXT],
        ),
    ] {
        if revision > 1 {
            let from = format!("{}", revision - 1);
            let said = format!("refreshed {name} to revision {revision}\n");
            toolkit(at, &["refresh", name, &from, file, "grants"], &said);
        }
        let copy = copied(at, name, revision, text);
        let validation = openbindings::validate_document(&*copy).expect("an OpenBindings 0.2 text");
        let document = validation.conformant().expect("a conformant document");

        let ran = invoke(&runner, document, ENTRY, &json!({"text": TEXT})).await;
        let (to_sorter, to_counter) = (sorter.take(), counter.take());
        let case = format!("kept runner, {name} at revision {revision}");
        println!("{case}: {ran:?}; sorter {to_sorter:?}; counter {to_counter:?}");
        assert_eq!(ran.end, end, "{case}");
        if matches!(ran.end, End::Answer(_)) {
            assert_eq!(ran.bindings, [ENTRY_BINDING], "{case}");
        }
        assert_eq!(to_sorter, sorted, "{case}: the sorter");
        assert_eq!(to_counter, counted, "{case}: the counter of first lines");
    }
}

/// Trial characterization of P11's supply, not a draft or adoption decision. This
/// pins what the test runner does with two links for `countFirst`: it uses the first
/// listed. Read as two designations that count, for two realizations, the draft
/// permits only *unstarted*, with no calls. So a pass here records a difference from
/// the draft, not agreement with it.
///
/// Both runs are of one installed copy, over new suppliers of the same two behaviors.
/// The assertions show each counter used in one order and not in the other. From the
/// runner's source, both links are eligible under its rule: the dependency's operation
/// key and a binding of an accepted kind. That is not the contract comparison, where
/// [offers] asserts `Cannot` for the every-line counter and the pair's `counter`. What
/// the draft permits, above, is an assumed reading that nothing here asserts. A
/// supplier records a text once it has read a valid input, before it answers.
#[tokio::test]
async fn trial_characterization_of_two_links_for_one_operation_the_first_listed_is_used() {
    let dir = installed();
    let mine = copied(dir.path(), "mine", 1, PAIR);
    let validation = openbindings::validate_document(&*mine).expect("an OpenBindings 0.2 text");
    let document = validation.conformant().expect("a conformant document");

    for (every_line_first, words) in [(false, 1), (true, 4)] {
        let sorter = Leaf::sorter(answers_sorted);
        let (first, every) = (Leaf::counter(), total_counter());
        let mut links = vec![
            link("countFirst", &first, counts_first),
            link("countFirst", &every, counts_all),
        ];
        if every_line_first {
            links.reverse();
        }
        links.push(link("sortLines", &sorter, answers_sorted));

        let input = json!({"text": TEXT});
        let ran = invoke(&Runner { links }, document.clone(), ENTRY, &input).await;
        let order = format!("every-line counter first: {every_line_first}");
        println!("{order}: {ran:?}");
        assert_eq!(ran.end, End::Answer(json!({"words": words})), "{order}");
        assert_eq!(ran.bindings, [ENTRY_BINDING], "{order}");
        assert_eq!(sorter.take(), [TEXT], "{order}: the sorter");
        let (used, unused) = if every_line_first {
            (&every, &first)
        } else {
            (&first, &every)
        };
        assert_eq!(used.take(), [SORTED], "{order}: the first listed");
        assert!(
            unused.take().is_empty(),
            "{order}: the second listed was called"
        );
    }
}

/// Trial characterization only: what the check says of one supplier, and what the
/// runner does with it under two link keys. It does not say what either should do.
///
/// The check compares the name in the supplier's document, `countAll`, with the
/// dependency's `countFirst`, and is given no link. The runner compares the link's key
/// with `countFirst`, and then calls the link's operation, `countAll`. One sorter and
/// one counter are in both runs, and only the key of the counter's link changes.
#[tokio::test]
async fn a_links_key_and_not_the_check_decides_whether_a_supplier_is_used() {
    let validation = openbindings::validate_document(PAIR).expect("an OpenBindings 0.2 text");
    let document = validation.conformant().expect("a conformant document");
    let (sorter, every) = (Leaf::sorter(answers_sorted), total_counter());

    // `Cannot`, as no operation corresponds. No schema is found incompatible.
    offers(&every, PAIR, "counter", "countFirst");

    let unlinked = End::Stop {
        code: UNLINKED.to_owned(),
        data: Some(json!({"step": "count", "dependency": "counter"})),
    };
    let four = End::Answer(json!({"words": 4}));
    for (key, end, sorted, counted) in [
        (COUNT_ALL, unlinked, vec![], vec![]),
        ("countFirst", four, vec![TEXT], vec![SORTED]),
    ] {
        let links = vec![
            link("sortLines", &sorter, answers_sorted),
            link(key, &every, counts_all),
        ];
        let input = json!({"text": TEXT});
        let ran = invoke(&Runner { links }, document.clone(), ENTRY, &input).await;
        println!("countAll supplier linked as {key}: {ran:?}");
        assert_eq!(ran.end, end, "{key}");
        assert_eq!(sorter.take(), sorted, "{key}: the sorter");
        assert_eq!(every.take(), counted, "{key}: the counter of every line");
    }
}

/// The code that the last test's counter fails with. It is the supplier's own, and no
/// document here states it.
const BLANK: &str = "counter.blank";

/// Each call that reached a supplier, in order: the supplier's own operation, and the
/// operation it was asked for.
type Reached = Rc<RefCell<Vec<(&'static str, String)>>>;

/// A [Memory] that may fail a text it has read, where `fails` gives the error's data.
/// The text alone decides, so nothing carries over from one call to the next. It notes
/// each call in `reached` before it reads the input, so a call that gives it none, or
/// that is dropped, is noted too.
struct Strict {
    own: &'static str,
    memory: Memory,
    fails: fn(&str) -> Option<Value>,
    reached: Reached,
}

impl CanActOnKind for Strict {
    fn can_act_on(&self, kind: &str) -> bool {
        self.memory.can_act_on(kind)
    }
}

impl BindingInvoker for Strict {
    type Invoke<'a> = <Memory as BindingInvoker>::Invoke<'a>;
    type Preflight<'a> = <Memory as BindingInvoker>::Preflight<'a>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        let binding = request.interface.binding(&request.binding);
        let asked = binding.map(|found| found.operation_key().into_owned());
        let call = (self.own, asked.unwrap_or_default());
        self.reached.borrow_mut().push(call);
        Box::pin(async move {
            let input = plain(&io.next().await.ok_or_else(InvocationError::refused)?);
            io.close_input();
            let text = input["text"]
                .as_str()
                .ok_or_else(InvocationError::refused)?;
            self.memory.received.borrow_mut().push(text.to_owned());
            if let Some(data) = (self.fails)(text) {
                return Err(InvocationError::new(BLANK, Some(exact(&data))).unwrap());
            }
            io.send(exact(&(self.memory.answer)(text))).await
        })
    }

    fn handle_preflight(
        &self,
        request: BindingRequest,
        token: CancellationToken,
    ) -> Self::Preflight<'_> {
        self.memory.handle_preflight(request, token)
    }
}

/// [link], under the leaf's own operation, with a provider that may fail.
fn strict(
    leaf: &Leaf,
    answer: fn(&str) -> Value,
    fails: fn(&str) -> Option<Value>,
    reached: &Reached,
) -> Link<Strict> {
    let Link {
        contract,
        document,
        operation,
        provider: memory,
    } = link(leaf.operation, leaf, answer);
    Link {
        contract,
        document,
        operation,
        provider: Strict {
            own: leaf.operation,
            memory,
            fails,
            reached: reached.clone(),
        },
    }
}

fn never(_: &str) -> Option<Value> {
    None
}

fn on_a_blank_first_line(text: &str) -> Option<Value> {
    let first = text.lines().next().unwrap_or_default();
    first
        .trim()
        .is_empty()
        .then(|| json!({"blank": "first line"}))
}

/// Trial characterization only: how a linked supplier's failure and a missing link each
/// reach the caller, and that a runner still answers after the first. It does not say
/// what a host should report, or whether it should keep a runner.
///
/// The failure is an error that the counter ends its call with, not an answer shaped
/// like one. Both stops name the step `count` and the dependency `counter`. They differ
/// in the code, in the supplier's own end, which only the failure has, and in the
/// records: the failed run calls each supplier once, in order, and the unlinked run calls
/// none. The kept runner is then given [TEXT], and its links and suppliers are the same.
#[tokio::test]
async fn a_linked_suppliers_failure_is_not_the_unlinked_stop_and_its_runner_still_answers() {
    const GIVEN: &str = "zulu has three\n\nalpha";
    const BLANK_FIRST: &str = "\nalpha\nzulu has three\n";

    let validation = openbindings::validate_document(PAIR).expect("an OpenBindings 0.2 text");
    let document = validation.conformant().expect("a conformant document");
    let (sorter, counter) = (Leaf::sorter(answers_sorted), Leaf::counter());
    let reached = Reached::default();
    let each_once = ["sortLines", "countFirst"].map(|own| (own, own.to_owned()));
    let kept = Runner {
        links: vec![
            strict(&sorter, answers_sorted, never, &reached),
            strict(&counter, counts_first, on_a_blank_first_line, &reached),
        ],
    };

    let failed = End::Stop {
        code: FAILED.to_owned(),
        data: Some(json!({
            "step": "count",
            "dependency": "counter",
            "call": {"code": BLANK, "data": {"blank": "first line"}},
        })),
    };
    let input = json!({"text": GIVEN});
    let ran = invoke(&kept, document.clone(), ENTRY, &input).await;
    println!("linked, and the counter fails: {ran:?}");
    assert_eq!(ran.end, failed);
    assert_eq!(reached.take(), each_once, "failed: the calls");
    assert_eq!(sorter.take(), [GIVEN], "failed: the sorter");
    assert_eq!(counter.take(), [BLANK_FIRST], "failed: the counter");

    let valid = json!({"text": TEXT});
    let ran = invoke(&kept, document.clone(), ENTRY, &valid).await;
    println!("the same runner, given a valid text: {ran:?}");
    assert_eq!(ran.end, End::Answer(json!({"words": 1})));
    assert_eq!(ran.bindings, [ENTRY_BINDING]);
    assert_eq!(reached.take(), each_once, "after the failure: the calls");
    assert_eq!(sorter.take(), [TEXT], "after the failure: the sorter");
    assert_eq!(counter.take(), [SORTED], "after the failure: the counter");

    // The text that failed above, with the counter's link left out.
    let links = vec![strict(&sorter, answers_sorted, never, &reached)];
    let ran = invoke(&Runner { links }, document, ENTRY, &input).await;
    println!("the counter unlinked: {ran:?}");
    let unlinked = End::Stop {
        code: UNLINKED.to_owned(),
        data: Some(json!({"step": "count", "dependency": "counter"})),
    };
    assert_eq!(ran.end, unlinked);
    assert_eq!(reached.take(), [], "unlinked: a supplier was called");
}
