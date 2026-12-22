//! AC-14: whether a candidate serves a real authored dependency, answered
//! by the actual `ob compat <candidate> <contract> --dependency <key>` and,
//! on the same bytes, by an in-process consumer (crates/compat-host) that
//! links no part of the CLI. Both take the answer from
//! `ob_compat::dependency`, which resolves the dependency in the declaring
//! document and makes the SDK's comparison itself: the dependency's
//! operation, checked as realized, within ob's limits. Words and exit
//! statuses are the CLI's; this file maps the consumer's values to them
//! only to compare.
use ob_compat::dependency::{Checked, Serving, Unresolved};
use ob_compat_host::{self as host, Document, Refused};
use openbindings::{Conformance, ConformantDocument};
use openbindings_schema_comparison::{self as sdk, ComparisonContext, OperationRole, Verdict};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::process::{Command, Output, Stdio};

const CANDIDATE: &str = "candidate.obi.json";
const CONTRACT: &str = "contract.obi.json";

fn doc(operations: Value) -> Value {
    json!({"openbindings": "0.2.0", "operations": operations})
}

// ---- The actual CLI

/// `ob <args>` with `files` written in a fresh directory that holds its
/// per-user state too.
fn ob(files: &[(&str, String)], args: &[&str]) -> Output {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(args)
        .current_dir(dir.path())
        .env("OB_CONFIG_DIR", dir.path().join("config"))
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn compat(candidate: impl ToString, contract: impl ToString, args: &[&str]) -> Output {
    let argv = [&["compat", CANDIDATE, CONTRACT][..], args].concat();
    let files = [
        (CANDIDATE, candidate.to_string()),
        (CONTRACT, contract.to_string()),
    ];
    ob(&files, &argv)
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

// ---- Pairing

fn word(serving: Serving) -> &'static str {
    match serving {
        Serving::Cannot => "cannot-serve",
        Serving::Undecided => "no-verdict",
        Serving::Serves => "serves",
    }
}
fn exit(serving: Serving) -> i32 {
    match serving {
        Serving::Cannot => 1,
        Serving::Undecided => 4,
        Serving::Serves => 0,
    }
}
fn verdict_word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Compatible => "compatible",
        Verdict::Incompatible => "incompatible",
        Verdict::Indeterminate => "indeterminate",
    }
}
/// The CLI's exit status and code for a refusal.
fn refused(refusal: &Refused) -> (i32, &'static str) {
    match refusal {
        Refused::Unsupported { .. } => (3, "ERR_UNSUPPORTED_VERSION"),
        Refused::NotConformant {
            conclusion: Conformance::Undetermined,
            ..
        } => (4, "ERR_DOCUMENT_UNDETERMINED"),
        Refused::NotConformant { .. } => (3, "ERR_DOCUMENT_NON_CONFORMANT"),
        Refused::Unresolved(_) => (2, "no dependency named"),
        Refused::NoVerdict(_) => (4, "gives no verdict"),
    }
}

/// A corresponding operation: its key, verdict and serving, and each
/// binding's key, source, kind and kind match.
type Seen = (String, String, String, Vec<(String, String, String, bool)>);

/// The rows of the CLI's report, in its order, each failed comparison
/// (labelled error) read as the indeterminate verdict it is.
fn reported(report: &Value) -> Vec<Seen> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    (report["operations"].as_array().unwrap().iter())
        .filter(|row| row.get("operation").is_some())
        .map(|row| {
            let verdict = match row["verdict"].as_str().unwrap() {
                "error" => "indeterminate",
                verdict => verdict,
            };
            let bindings = (row["bindings"].as_array().unwrap().iter())
                .map(|b| {
                    let meets = b["meetsKinds"].as_bool().unwrap();
                    (text(&b["key"]), text(&b["source"]), text(&b["kind"]), meets)
                })
                .collect::<Vec<_>>();
            let (key, serving) = (text(&row["operation"]), text(&row["serving"]));
            (key, verdict.to_owned(), serving, bindings)
        })
        .collect()
}

/// The consumer's candidates, in its order.
fn held(checked: &Checked) -> Vec<Seen> {
    (checked.candidates().iter())
        .map(|c| {
            let bindings = (c.bindings().iter())
                .map(|(binding, meets)| {
                    let source = binding.source();
                    let (key, kind) = (source.key().to_owned(), source.kind().into_owned());
                    (binding.key().to_owned(), key, kind, *meets)
                })
                .collect::<Vec<_>>();
            let (verdict, serving) = (verdict_word(c.verdict()), word(c.serving()));
            let key = c.operation().to_owned();
            (key, verdict.to_owned(), serving.to_owned(), bindings)
        })
        .collect()
}

/// The CLI's `-F json` and the consumer on the same bytes: the same answer
/// and exit status, the same corresponding operations in the same order
/// with the same verdicts, servings and kind matches, and the same missing
/// operation. Also the CLI's report.
fn answered(candidate: impl ToString, contract: impl ToString, key: &str) -> (Checked, Value) {
    let (candidate, contract) = (candidate.to_string(), contract.to_string());
    let out = compat(&candidate, &contract, &["--dependency", key, "-F", "json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let checked = host::answer(candidate.as_bytes(), contract.as_bytes(), key).unwrap();
    assert_eq!(report["dependency"]["answer"], word(checked.answer()));
    assert_eq!(out.status.code(), Some(exit(checked.answer())));
    assert_eq!(reported(&report), held(&checked));
    let missing =
        (report["operations"].as_array().unwrap().iter()).any(|row| row.get("operation").is_none());
    assert_eq!(missing, checked.candidates().is_empty());
    (checked, report)
}

fn paired(candidate: impl ToString, contract: impl ToString, key: &str) -> Checked {
    answered(candidate, contract, key).0
}

/// The CLI's refusal and the consumer's on the same bytes.
fn refusal(candidate: impl ToString, contract: impl ToString, key: &str) -> Refused {
    let (candidate, contract) = (candidate.to_string(), contract.to_string());
    let out = compat(&candidate, &contract, &["--dependency", key, "-F", "json"]);
    let refusal = host::answer(candidate.as_bytes(), contract.as_bytes(), key).unwrap_err();
    let (status, code) = refused(&refusal);
    assert_eq!(out.status.code(), Some(status), "{refusal:?}");
    assert!(
        out.stdout.is_empty() && stderr(&out).contains(code),
        "{}",
        stderr(&out)
    );
    refusal
}

fn servings(checked: &Checked) -> Vec<(&str, Serving)> {
    (checked.candidates().iter())
        .map(|c| (c.operation(), c.serving()))
        .collect()
}

/// A slot's verdict, or the kind of the failure the CLI labels error.
type Slot = Option<Result<Verdict, sdk::ComparisonFailureKind>>;

/// The SDK's record, in the consumer's check, of the candidate's operation
/// `provided`: its input slot and its output slot.
fn slots(checked: &Checked, provided: &str) -> (Slot, Slot) {
    fn slot(slot: Option<&Result<sdk::Comparison, sdk::ComparisonFailure>>) -> Slot {
        slot.map(|slot| {
            slot.as_ref()
                .map(sdk::Comparison::verdict)
                .map_err(sdk::ComparisonFailure::kind)
        })
    }
    let operation = (checked.interface().operations().iter())
        .find(|o| o.provided() == Some(provided))
        .unwrap();
    (slot(operation.input()), slot(operation.output()))
}

fn conformant(text: &str) -> ConformantDocument {
    let validation = openbindings::validate_document(text).unwrap();
    validation.conformant().unwrap()
}

// ---- Evidence

/// The contract's operation, with two aliases, is carried by three of the
/// candidate's: by an alias of its own, and by two keys that are the
/// contract's aliases. One is incompatible, one undecided, one compatible;
/// the bindings' kinds decide which count.
#[test]
fn the_best_corresponding_operation_answers_and_the_kinds_decide_which_count() {
    let mut contract =
        doc(json!({"contract": {"aliases": ["second", "third"], "input": {"type": "string"}}}));
    contract["dependencies"] = json!({"d": {"operation": "contract", "kinds": ["grpc"]}});
    let mut candidate = doc(json!({
        "one": {"aliases": ["contract"], "input": {"type": "number"}},
        "second": {"input": {"type": "string", "pattern": "a"}},
        "third": {"input": {"type": "string"}}
    }));
    candidate["sources"] = json!({"g": {"kind": "grpc"}, "h": {"kind": "http"}});
    candidate["bindings"] = json!({
        "one.grpc": {"operation": "one", "source": "g"},
        "second.grpc": {"operation": "second", "source": "g"},
        "third.grpc": {"operation": "third", "source": "g"}
    });
    use Serving::*;
    let (checked, report) = answered(&candidate, &contract, "d");
    let each = [("one", Cannot), ("second", Undecided), ("third", Serves)];
    assert_eq!(servings(&checked), each);
    assert_eq!(checked.answer(), Serves);
    // The undecided one is no failed comparison: the SDK's record holds an
    // indeterminate verdict, and the CLI labels it so, not error.
    let indeterminate = Some(Ok(Verdict::Indeterminate));
    assert_eq!(slots(&checked, "second"), (indeterminate, None));
    assert_eq!(report["operations"][1]["operation"], "second");
    assert_eq!(report["operations"][1]["verdict"], "indeterminate");

    // The compatible one meets no kind: the undecided one is the answer,
    // not the incompatible one.
    candidate["bindings"]["third.grpc"]["source"] = json!("h");
    let checked = paired(&candidate, &contract, "d");
    let each = [("one", Cannot), ("second", Undecided), ("third", Cannot)];
    assert_eq!(servings(&checked), each);
    assert_eq!(checked.answer(), Undecided);
    let text = compat(&candidate, &contract, &["--dependency", "d"]);
    let stdout = String::from_utf8(text.stdout).unwrap();
    let line = "\nanswer: no verdict for d, because one is incompatible; the comparison of second is indeterminate; no binding of third meets the kinds\n";
    assert!(stdout.ends_with(line), "{stdout}");

    candidate["bindings"]["second.grpc"]["source"] = json!("h");
    assert_eq!(paired(&candidate, &contract, "d").answer(), Cannot);

    // With no kinds, every binding meets them.
    contract["dependencies"]["d"]
        .as_object_mut()
        .unwrap()
        .remove("kinds");
    let checked = paired(&candidate, &contract, "d");
    assert_eq!(checked.answer(), Serves);
    let mut bindings = checked.candidates().iter().flat_map(|c| c.bindings());
    assert!(bindings.all(|(_, meets)| *meets));
}

/// Two operations serve, each by an alias the contract publishes. The
/// answer names the first in the candidate's order, not the SDK's sorted
/// one, and the CLI's text names the same operation and bindings. The
/// documents are text, so their member order is the one written.
#[test]
fn the_first_that_serves_in_the_candidates_order_is_named() {
    let contract = r#"{"openbindings": "0.2.0",
        "operations": {"op": {"aliases": ["one", "two"]}},
        "dependencies": {"d": {"operation": "op"}}}"#;
    let candidate = r#"{"openbindings": "0.2.0",
        "operations": {"zulu": {"aliases": ["one"]}, "alpha": {"aliases": ["two"]}},
        "sources": {"g": {"kind": "grpc"}},
        "bindings": {"z.g": {"operation": "zulu", "source": "g"},
            "a.g": {"operation": "alpha", "source": "g"}}}"#;
    let checked = paired(candidate, contract, "d");
    use Serving::*;
    assert_eq!(servings(&checked), [("zulu", Serves), ("alpha", Serves)]);
    let serving = checked.serving().unwrap();
    assert_eq!(serving.operation(), "zulu");
    let through: Vec<_> = (serving.bindings().iter())
        .filter(|(_, meets)| *meets)
        .map(|(binding, _)| binding.key())
        .collect();
    assert_eq!(through, ["z.g"]);
    let out = compat(candidate, contract, &["--dependency", "d"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.ends_with("\nanswer: zulu serves d, through z.g\n"),
        "{stdout}"
    );
}

/// A comparison that fails gives no verdict, so a candidate whose binding
/// meets the kinds is undecided: at a schema ob does not fetch, and at
/// ob's fixed work limit, which both take from ob_compat. An incompatible
/// one cannot serve.
#[test]
fn a_failed_comparison_is_no_verdict_never_incompatible() {
    let mut contract = doc(json!({"op": {"input": {"type": "object"}}}));
    contract["dependencies"] = json!({"d": {"operation": "op"}});
    let candidate = |input: Value| {
        let mut candidate = doc(json!({"op": {"input": input}}));
        candidate["sources"] = json!({"g": {"kind": "grpc"}});
        candidate["bindings"] = json!({"op.g": {"operation": "op", "source": "g"}});
        candidate
    };
    let external = candidate(json!({"$ref": "https://example.com/s.json"}));
    let (checked, report) = answered(&external, &contract, "d");
    assert_eq!(checked.answer(), Serving::Undecided);
    assert_eq!(checked.candidates()[0].verdict(), Verdict::Indeterminate);
    let missing = Some(Err(sdk::ComparisonFailureKind::MissingReference));
    assert_eq!(slots(&checked, "op"), (missing, None));
    assert_eq!(report["operations"][0]["verdict"], "error");
    assert_eq!(
        report["operations"][0]["issues"][0]["issue"],
        "comparison-error"
    );

    let string = candidate(json!({"type": "string"}));
    let checked = paired(&string, &contract, "d");
    assert_eq!(checked.answer(), Serving::Cannot);
    assert_eq!(checked.candidates()[0].verdict(), Verdict::Incompatible);

    // tests/compare.rs's doubled anyOf, one level past where it reaches
    // MAX_WORK checked both ways, so the realized check alone reaches it.
    let doubled = |levels: usize| {
        let leaf = json!({"const": "x".repeat(200_000)});
        let mut schemas = serde_json::Map::from_iter([("S0".to_owned(), leaf)]);
        for level in 1..=levels {
            let below = json!({"$ref": format!("#/schemas/S{}", level - 1)});
            schemas.insert(format!("S{level}"), json!({"anyOf": [below, below]}));
        }
        let mut d = doc(json!({"big": {"output": {"$ref": format!("#/schemas/S{levels}")}}}));
        d["schemas"] = Value::Object(schemas);
        d
    };
    let mut contract = doubled(15);
    contract["dependencies"] = json!({"d": {"operation": "big"}});
    let mut candidate = doubled(15);
    candidate["sources"] = json!({"g": {"kind": "grpc"}});
    candidate["bindings"] = json!({"big.g": {"operation": "big", "source": "g"}});
    let (checked, report) = answered(&candidate, &contract, "d");
    assert_eq!(checked.answer(), Serving::Undecided);
    assert_eq!(checked.candidates()[0].verdict(), Verdict::Indeterminate);
    let work = Some(Err(sdk::ComparisonFailureKind::LimitExceeded("work")));
    assert_eq!(slots(&checked, "big"), (None, work));
    assert_eq!(report["operations"][0]["verdict"], "error");
    let issue = &report["operations"][0]["issues"][0];
    assert_eq!(issue["issue"], "comparison-error");
    let detail = issue["detail"].as_str().unwrap();
    assert!(
        detail.contains("ob's fixed work limit of 1,000,000,000"),
        "{detail}"
    );
}

#[test]
fn nothing_corresponding_or_nothing_bound_cannot_serve() {
    let mut contract = doc(json!({"op": {"aliases": ["run"]}}));
    contract["dependencies"] = json!({"d": {"operation": "op"}});
    let checked = paired(doc(json!({"other": {}})), &contract, "d");
    assert!(checked.candidates().is_empty());
    assert_eq!(checked.answer(), Serving::Cannot);

    let checked = paired(doc(json!({"run": {}})), &contract, "d");
    let [only] = checked.candidates() else {
        panic!("one corresponding operation");
    };
    assert_eq!(only.verdict(), Verdict::Compatible);
    assert!(only.bindings().is_empty());
    assert_eq!(checked.answer(), Serving::Cannot);
}

/// The dependency asks one question, whether the candidate realizes its
/// operation: it accepts every input the contract allows and returns only
/// outputs the contract allows, whatever roles the candidate's own bindings
/// and dependencies give that operation. --check-as is not a choice with
/// --dependency.
#[test]
fn the_dependency_asks_only_whether_the_candidate_realizes_it() {
    let bound = |operation: Value| {
        let mut candidate = doc(json!({"send": operation}));
        candidate["sources"] = json!({"g": {"kind": "grpc"}});
        candidate["bindings"] = json!({"send.g": {"operation": "send", "source": "g"}});
        candidate
    };
    let contract = |operation: Value| {
        let mut contract = doc(json!({"send": operation}));
        contract["dependencies"] = json!({"d": {"operation": "send"}});
        contract
    };
    let (one, two) = (
        json!({"type": "string"}),
        json!({"type": ["string", "number"]}),
    );
    use Serving::*;
    for (theirs, ours, serving) in [
        // A wider input, a narrower output: realized.
        (json!({"input": one}), json!({"input": two}), Serves),
        (json!({"output": two}), json!({"output": one}), Serves),
        // A narrower input, a wider output: not.
        (json!({"input": two}), json!({"input": one}), Cannot),
        (json!({"output": one}), json!({"output": two}), Cannot),
    ] {
        let answer = paired(bound(ours.clone()), contract(theirs.clone()), "d").answer();
        assert_eq!(answer, serving, "{theirs} by {ours}");
    }

    // The candidate's own dependency on the operation makes plain compat
    // check it both ways, and the consumed side breaks; the dependency
    // still serves.
    let contract = contract(json!({"input": one}));
    let mut candidate = bound(json!({"input": two}));
    candidate["dependencies"] = json!({"own": {"operation": "send"}});
    assert_eq!(paired(&candidate, &contract, "d").answer(), Serves);
    let plain = compat(&candidate, &contract, &["-F", "json"]);
    assert_eq!(plain.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(report["verdict"], "incompatible");
    let chosen = compat(
        &candidate,
        &contract,
        &["--dependency", "d", "--check-as", "both"],
    );
    assert_eq!(chosen.status.code(), Some(2));

    // A control: asked both ways, as plain compat asks, the SDK finds the
    // same pair incompatible as consumed. The role ob_compat fixes decides.
    let (theirs, ours) = (
        conformant(&contract.to_string()),
        conformant(&candidate.to_string()),
    );
    let context = |doc: &ConformantDocument| ComparisonContext::new(doc.document().value().clone());
    let both = sdk::check_interface(
        &theirs,
        &ours,
        &context(&theirs),
        &context(&ours),
        &|op| op.key() == "send",
        &|_, _| Some(OperationRole::Both),
        &ob_compat::limits(),
    )
    .unwrap();
    let verdicts: Vec<_> = (both.operations().iter())
        .map(|o| {
            (
                o.role(),
                ob_compat::verdict([o.input(), o.output()].into_iter().flatten()),
            )
        })
        .collect();
    let realized = (Some(OperationRole::Realized), Verdict::Compatible);
    let consumed = (Some(OperationRole::Consumed), Verdict::Incompatible);
    assert_eq!(verdicts, [realized, consumed]);
}

/// The dependency and its kinds are the contract's: the candidate's own
/// dependency of the same key, of other kinds, plays no part, and one only
/// the candidate declares is told apart from one nobody declares.
#[test]
fn the_dependency_is_the_declaring_documents() {
    let mut contract = doc(json!({"op": {}}));
    contract["dependencies"] = json!({"d": {"operation": "op", "kinds": ["grpc"]}});
    let mut candidate = doc(json!({"op": {}}));
    candidate["sources"] = json!({"g": {"kind": "grpc"}});
    candidate["bindings"] = json!({"op.g": {"operation": "op", "source": "g"}});
    candidate["dependencies"] = json!({
        "d": {"operation": "op", "kinds": ["http"]},
        "e": {"operation": "op"}
    });
    assert_eq!(paired(&candidate, &contract, "d").answer(), Serving::Serves);

    for (key, unresolved, swapped) in [
        ("e", Unresolved::DeclaredByCandidate, true),
        ("absent", Unresolved::Undeclared, false),
    ] {
        let refused = refusal(&candidate, &contract, key);
        assert_eq!(refused, Refused::Unresolved(unresolved));
        let out = compat(&candidate, &contract, &["--dependency", key]);
        assert_eq!(stderr(&out).contains("give it second"), swapped, "{key}");
    }
}

/// Each document is admitted as ob admits it, the candidate first, and each
/// refusal is typed as ob's exit status and code tell it apart: a version
/// outside ob's line (3), a non-conformant document (3), an undetermined
/// one, here past ob's nesting limit (4).
#[test]
fn each_refusal_is_told_apart_as_the_cli_tells_it() {
    let mut contract = doc(json!({"op": {}}));
    contract["dependencies"] = json!({"d": {"operation": "op"}});
    let candidate = doc(json!({"op": {}})).to_string();
    let contract = contract.to_string();
    let future = r#"{"openbindings": "0.3.0"}"#;
    let deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    let unsupported = |document| Refused::Unsupported {
        document,
        declared: "0.3.0".to_owned(),
    };
    let non_conformant = |document| Refused::NotConformant {
        document,
        conclusion: Conformance::NonConformant,
    };
    let undetermined = |document| Refused::NotConformant {
        document,
        conclusion: Conformance::Undetermined,
    };
    use Document::*;
    let (candidate, contract, deep) = (candidate.as_str(), contract.as_str(), deep.as_str());
    for (ours, theirs, expected) in [
        (future, contract, unsupported(Candidate)),
        (candidate, future, unsupported(Declaring)),
        ("{}", contract, non_conformant(Candidate)),
        (candidate, "{}", non_conformant(Declaring)),
        (deep, contract, undetermined(Candidate)),
        (candidate, deep, undetermined(Declaring)),
        // Both refused: the candidate's is the one given.
        ("{}", deep, non_conformant(Candidate)),
    ] {
        assert_eq!(refusal(ours, theirs, "d"), expected);
    }
}

// ---- What the consumer links

/// Each package's dependencies as Cargo.lock records them: of every kind
/// and for every target, so at least what any build of it links.
fn locked() -> HashMap<String, BTreeSet<String>> {
    let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.lock"));
    let lock = lock.unwrap();
    let mut packages: HashMap<String, BTreeSet<String>> = HashMap::new();
    for block in lock.split("[[package]]").skip(1) {
        let name = (block.lines())
            .find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
            .unwrap();
        let listed = (block.split_once("dependencies = ["))
            .map_or("", |(_, rest)| rest.split(']').next().unwrap());
        let names = (listed.lines())
            .filter_map(|line| line.trim().strip_prefix('"')?.split(['"', ' ']).next())
            .map(str::to_owned);
        packages.entry(name.to_owned()).or_default().extend(names);
    }
    packages
}

fn reached(packages: &HashMap<String, BTreeSet<String>>, root: &str) -> BTreeSet<String> {
    let (mut seen, mut next) = (BTreeSet::new(), vec![root.to_owned()]);
    while let Some(name) = next.pop() {
        if seen.insert(name.clone()) {
            next.extend(packages.get(&name).into_iter().flatten().cloned());
        }
    }
    seen
}

/// The shared crate links the SDK alone, and the consumer adds only ob's
/// admission limits: neither reaches the CLI, its argument parsing, network
/// stack or runtime, which the CLI's own package does reach (the control).
#[test]
fn the_consumer_links_no_part_of_the_cli() {
    let packages = locked();
    let direct = |name: &str| packages[name].iter().cloned().collect::<Vec<_>>();
    let shared = ["openbindings", "openbindings-schema-comparison"];
    assert_eq!(direct("ob-compat"), shared);
    let consumer = ["ob-compat", "ob-validate", shared[0], shared[1]];
    assert_eq!(direct("ob-compat-host"), consumer);
    let cli = [
        "openbindings-cli",
        "clap",
        "clap_complete",
        "tokio",
        "reqwest",
        "hyper",
        "hyper-util",
        "rustls",
        "openbindings-openapi",
        "openbindings-invocation",
        "dynamic-openapi-client",
    ];
    let full = reached(&packages, "openbindings-cli");
    let missed: Vec<_> = cli.iter().filter(|name| !full.contains(**name)).collect();
    assert!(missed.is_empty(), "the control reaches none of {missed:?}");
    for root in ["ob-compat", "ob-compat-host"] {
        let reach = reached(&packages, root);
        let linked: Vec<_> = cli.iter().filter(|name| reach.contains(**name)).collect();
        assert!(linked.is_empty(), "{root} reaches {linked:?}");
    }
    assert!(reached(&packages, "ob-compat-host").contains("ob-compat"));
}
