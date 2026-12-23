//! `ob_compat` called in process, with no part of the CLI, beside the actual
//! `ob compat --dependency` and `ob merge` on the same bytes. ob links the
//! same crate, so these fail when the CLI's own path decides something apart
//! from it: an operation's verdict, which binding's kind counts, the order,
//! the answer, or what a merge changed. Both documents are admitted under
//! ob's limits (`ob_validate::document_limits`), as ob admits them.
use ob_compat::{
    changes::{Change, TooLarge, differences},
    dependency::{Checked, Serving, Unresolved, check, resolve},
    roles::Roles,
};
use openbindings::{ConformantDocument, Document, JsonValue};
use openbindings_schema_comparison::{
    self as sdk, ComparisonContext, ComparisonFailureKind, OperationRole, Verdict,
};
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};

struct Files(tempfile::TempDir);
impl Files {
    fn new(a: &str, b: &str) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        std::fs::write(dir.path().join("a"), a).unwrap();
        std::fs::write(dir.path().join("b"), b).unwrap();
        Self(dir)
    }
    fn ours(&self) -> String {
        std::fs::read_to_string(self.0.path().join("a")).unwrap()
    }
    fn ob(&self, command: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ob"))
            .args([command, "a", "b"])
            .args(args)
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}
fn admitted(text: &str) -> ConformantDocument {
    let validation = ob_validate::document_limits::validate(text.as_bytes()).unwrap();
    validation.conformant().unwrap()
}
fn doc(operations: Value) -> Value {
    json!({"openbindings": "0.2.0", "operations": operations})
}
/// `document`, its `operation` bound to a source of kind grpc.
fn bound(mut document: Value, operation: &str) -> Value {
    document["sources"] = json!({"g": {"kind": "grpc"}});
    document["bindings"] = json!({"b.g": {"operation": operation, "source": "g"}});
    document
}
/// `document`, declaring the dependency d on `operation`.
fn needing(mut document: Value, operation: &str) -> Value {
    document["dependencies"] = json!({"d": {"operation": operation}});
    document
}

// ---- ob compat <candidate> <document> --dependency <key>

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
            let verdict = text(&row["verdict"]).replace("error", "indeterminate");
            let bindings = (row["bindings"].as_array().unwrap().iter())
                .map(|b| {
                    let meets = b["meetsKinds"].as_bool().unwrap();
                    (text(&b["key"]), text(&b["source"]), text(&b["kind"]), meets)
                })
                .collect();
            (
                text(&row["operation"]),
                verdict,
                text(&row["serving"]),
                bindings,
            )
        })
        .collect()
}
fn word(serving: Serving) -> &'static str {
    match serving {
        Serving::Cannot => "cannot-serve",
        Serving::Undecided => "no-verdict",
        Serving::Serves => "serves",
    }
}
/// The SDK's record of the candidate's operation `key`.
fn record<'a>(checked: &'a Checked, key: &str) -> &'a sdk::OperationComparison {
    (checked.interface().operations().iter())
        .find(|operation| operation.provided() == Some(key))
        .unwrap()
}
fn verdict(record: &sdk::OperationComparison) -> Verdict {
    ob_compat::verdict([record.input(), record.output()].into_iter().flatten())
}
/// The crate's candidates, in its order.
fn held(checked: &Checked) -> Vec<Seen> {
    (checked.candidates().iter())
        .map(|c| {
            let verdict = match verdict(record(checked, c.operation())) {
                Verdict::Compatible => "compatible",
                Verdict::Incompatible => "incompatible",
                Verdict::Indeterminate => "indeterminate",
            };
            let bindings = (c.bindings().iter())
                .map(|(binding, meets)| {
                    let source = binding.source();
                    let (key, kind) = (source.key().to_owned(), source.kind().into_owned());
                    (binding.key().to_owned(), key, kind, *meets)
                })
                .collect();
            let serving = word(c.serving()).to_owned();
            (c.operation().to_owned(), verdict.into(), serving, bindings)
        })
        .collect()
}

/// The CLI's `-F json` and the crate on the same bytes: the same answer and
/// exit status, the same corresponding operations in the same order with the
/// same verdicts, servings and kind matches, and the same missing operation.
/// Also the CLI's report.
fn paired(candidate: impl ToString, declaring: impl ToString) -> (Checked, Value) {
    let (candidate, declaring) = (candidate.to_string(), declaring.to_string());
    let out = Files::new(&candidate, &declaring).ob("compat", &["--dependency", "d", "-F", "json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let (candidate, declaring) = (admitted(&candidate), admitted(&declaring));
    let dependency = resolve(&declaring, &candidate, "d").unwrap();
    let checked = check(&dependency, &candidate).unwrap();
    let status = match checked.answer() {
        Serving::Cannot => 1,
        Serving::Undecided => 4,
        Serving::Serves => 0,
    };
    assert_eq!(out.status.code(), Some(status));
    assert_eq!(report["dependency"]["answer"], word(checked.answer()));
    assert_eq!(reported(&report), held(&checked));
    let missing =
        (report["operations"].as_array().unwrap().iter()).any(|row| row.get("operation").is_none());
    assert_eq!(missing, checked.candidates().is_empty());
    (checked, report)
}
fn servings(checked: &Checked) -> Vec<(&str, Serving)> {
    (checked.candidates().iter())
        .map(|c| (c.operation(), c.serving()))
        .collect()
}
/// The CLI's answer, the last line of its text.
fn said(candidate: impl ToString, declaring: impl ToString) -> String {
    let files = Files::new(&candidate.to_string(), &declaring.to_string());
    let text = String::from_utf8(files.ob("compat", &["--dependency", "d"]).stdout).unwrap();
    text.lines().last().unwrap().to_owned()
}

/// The declaring document's operation, with two aliases, is carried by three
/// of the candidate's: by an alias of its own, and by two keys that are those
/// aliases. One is incompatible, one undecided, one compatible; the bindings'
/// kinds decide which count.
#[test]
fn the_best_corresponding_operation_answers_and_the_kinds_decide_which_count() {
    use Serving::*;
    let mut declaring =
        doc(json!({"contract": {"aliases": ["second", "third"], "input": {"type": "string"}}}));
    declaring["dependencies"] = json!({"d": {"operation": "contract", "kinds": ["grpc"]}});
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
    let (checked, report) = paired(&candidate, &declaring);
    let each = [("one", Cannot), ("second", Undecided), ("third", Serves)];
    assert_eq!(servings(&checked), each);
    assert_eq!(checked.answer(), Serves);
    // The undecided one is no failed comparison, and the CLI says so.
    assert_eq!(report["operations"][1]["verdict"], "indeterminate");

    // The compatible one meets no kind: the undecided one is the answer,
    // not the incompatible one.
    candidate["bindings"]["third.grpc"]["source"] = json!("h");
    let (checked, _) = paired(&candidate, &declaring);
    let each = [("one", Cannot), ("second", Undecided), ("third", Cannot)];
    assert_eq!(servings(&checked), each);
    assert_eq!(checked.answer(), Undecided);
    assert_eq!(
        said(&candidate, &declaring),
        "answer: no verdict for d, because one is incompatible; the comparison of second is indeterminate; no binding of third meets the kinds"
    );

    candidate["bindings"]["second.grpc"]["source"] = json!("h");
    assert_eq!(paired(&candidate, &declaring).0.answer(), Cannot);

    // With no kinds, every binding meets them.
    declaring["dependencies"] = json!({"d": {"operation": "contract"}});
    let (checked, _) = paired(&candidate, &declaring);
    assert_eq!(checked.answer(), Serves);
    let mut bindings = checked.candidates().iter().flat_map(|c| c.bindings());
    assert!(bindings.all(|(_, meets)| *meets));
}

/// Two operations serve. The answer names the first in the candidate's
/// order, not the SDK's sorted one. The documents are text, so their member
/// order is the one written.
#[test]
fn the_first_that_serves_in_the_candidates_order_is_named() {
    let declaring = r#"{"openbindings": "0.2.0",
        "operations": {"op": {"aliases": ["one", "two"]}},
        "dependencies": {"d": {"operation": "op"}}}"#;
    let candidate = r#"{"openbindings": "0.2.0",
        "operations": {"zulu": {"aliases": ["one"]}, "alpha": {"aliases": ["two"]}},
        "sources": {"g": {"kind": "grpc"}},
        "bindings": {"z.g": {"operation": "zulu", "source": "g"},
            "a.g": {"operation": "alpha", "source": "g"}}}"#;
    let (checked, _) = paired(candidate, declaring);
    use Serving::*;
    assert_eq!(servings(&checked), [("zulu", Serves), ("alpha", Serves)]);
    assert_eq!(checked.first_serving().unwrap().operation(), "zulu");
    assert_eq!(
        said(candidate, declaring),
        "answer: zulu serves d, through z.g"
    );
}

/// A comparison that fails gives no verdict, so a candidate whose binding
/// meets the kinds is undecided: at a schema ob does not fetch, and at ob's
/// fixed work limit. An incompatible one cannot serve.
#[test]
fn a_failed_comparison_is_no_verdict_never_incompatible() {
    let failed = |candidate: Value, declaring: Value, key: &str| {
        let (checked, report) = paired(&candidate, &declaring);
        assert_eq!(servings(&checked), [(key, Serving::Undecided)]);
        assert_eq!(report["operations"][0]["verdict"], "error");
        let issue = &report["operations"][0]["issues"][0];
        assert_eq!(issue["issue"], "comparison-error");
        let detail = issue["detail"].as_str().unwrap().to_owned();
        let record = record(&checked, key);
        let slot = record.input().or(record.output()).unwrap();
        (slot.as_ref().err().unwrap().kind(), detail)
    };
    let declaring = needing(doc(json!({"op": {"input": {"type": "object"}}})), "op");
    let candidate = |input: Value| bound(doc(json!({"op": {"input": input}})), "op");
    let external = candidate(json!({"$ref": "https://example.com/s.json"}));
    let (kind, _) = failed(external, declaring.clone(), "op");
    assert_eq!(kind, ComparisonFailureKind::MissingReference);
    let (checked, _) = paired(candidate(json!({"type": "string"})), &declaring);
    assert_eq!(servings(&checked), [("op", Serving::Cannot)]);

    // tests/compare.rs's doubled anyOf, one level past where it reaches
    // MAX_WORK checked both ways, so the realized check alone reaches it.
    let leaf = json!({"const": "x".repeat(200_000)});
    let mut schemas = serde_json::Map::from_iter([("S0".to_owned(), leaf)]);
    for level in 1..=15 {
        let below = json!({"$ref": format!("#/schemas/S{}", level - 1)});
        schemas.insert(format!("S{level}"), json!({"anyOf": [below, below]}));
    }
    let mut doubled = doc(json!({"big": {"output": {"$ref": "#/schemas/S15"}}}));
    doubled["schemas"] = Value::Object(schemas);
    let (kind, detail) = failed(
        bound(doubled.clone(), "big"),
        needing(doubled, "big"),
        "big",
    );
    assert_eq!(kind, ComparisonFailureKind::LimitExceeded("work"));
    let limit = "ob's fixed work limit of 1,000,000,000";
    assert!(detail.contains(limit), "{detail}");
}

#[test]
fn nothing_corresponding_or_nothing_bound_cannot_serve() {
    let declaring = needing(doc(json!({"op": {"aliases": ["run"]}})), "op");
    let (checked, _) = paired(doc(json!({"other": {}})), &declaring);
    assert!(checked.candidates().is_empty());
    assert_eq!(checked.answer(), Serving::Cannot);
    let (checked, _) = paired(doc(json!({"run": {}})), &declaring);
    assert_eq!(servings(&checked), [("run", Serving::Cannot)]);
    assert_eq!(verdict(record(&checked, "run")), Verdict::Compatible);
}

/// The dependency asks one question, whether the candidate realizes its
/// operation: it accepts every input the declaring document allows and
/// returns only outputs it allows, whatever roles the candidate's own
/// bindings and dependencies give that operation.
#[test]
fn the_dependency_asks_only_whether_the_candidate_realizes_it() {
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
        let (checked, _) = paired(
            bound(doc(json!({"send": ours})), "send"),
            needing(doc(json!({"send": theirs})), "send"),
        );
        assert_eq!(checked.answer(), serving, "{theirs} by {ours}");
    }

    // The candidate's own dependency on the operation makes plain compat
    // check it both ways, and the consumed side breaks; the dependency
    // still serves.
    let declaring = needing(doc(json!({"send": {"input": one}})), "send");
    let candidate = needing(bound(doc(json!({"send": {"input": two}})), "send"), "send");
    assert_eq!(paired(&candidate, &declaring).0.answer(), Serves);
    let plain = Files::new(&candidate.to_string(), &declaring.to_string()).ob("compat", &[]);
    assert_eq!(plain.status.code(), Some(1));

    // A control: asked both ways, as plain compat asks, the SDK finds the
    // same pair incompatible as consumed. The role ob_compat fixes decides.
    let (theirs, ours) = (
        admitted(&declaring.to_string()),
        admitted(&candidate.to_string()),
    );
    let context = |doc: &ConformantDocument| ComparisonContext::new(doc.document().value().clone());
    let both = sdk::check_interface(
        &theirs,
        &ours,
        &context(&theirs),
        &context(&ours),
        &|_| true,
        &|_, _| Some(OperationRole::Both),
        &ob_compat::limits(),
    )
    .unwrap();
    let verdicts: Vec<_> = (both.operations().iter())
        .map(|operation| (operation.role(), verdict(operation)))
        .collect();
    let realized = (Some(OperationRole::Realized), Verdict::Compatible);
    let consumed = (Some(OperationRole::Consumed), Verdict::Incompatible);
    assert_eq!(verdicts, [realized, consumed]);
}

/// The dependency and its kinds are the declaring document's: the
/// candidate's own dependency of the same key, of other kinds, plays no part,
/// and one only the candidate declares is told apart from one nobody does.
#[test]
fn the_dependency_is_the_declaring_documents() {
    let mut declaring = doc(json!({"op": {}}));
    declaring["dependencies"] = json!({"d": {"operation": "op", "kinds": ["grpc"]}});
    let mut candidate = bound(doc(json!({"op": {}})), "op");
    candidate["dependencies"] = json!({
        "d": {"operation": "op", "kinds": ["http"]},
        "e": {"operation": "op"}
    });
    assert_eq!(paired(&candidate, &declaring).0.answer(), Serving::Serves);

    let (candidate, declaring) = (candidate.to_string(), declaring.to_string());
    for (key, unresolved, swapped) in [
        ("e", Unresolved::DeclaredByCandidate, true),
        ("absent", Unresolved::Undeclared, false),
    ] {
        let refused = resolve(&admitted(&declaring), &admitted(&candidate), key);
        assert_eq!(refused.err(), Some(unresolved));
        let out = Files::new(&candidate, &declaring).ob("compat", &["--dependency", key]);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{error}");
        assert!(error.contains("no dependency named"), "{error}");
        assert_eq!(error.contains("give it second"), swapped, "{error}");
    }
}

// ---- The role each operation is checked in

/// An operation's role is what the candidate does with it, and --check-as
/// decides only for one it neither binds nor consumes.
#[test]
fn an_operation_is_checked_in_the_role_the_document_gives_it() {
    let operation = json!({"output": {"type": "string"}});
    let operations = json!({
        "bound": operation, "used": operation, "both": operation, "neither": operation,
    });
    let mut document = needing(bound(doc(operations), "bound"), "used");
    document["bindings"]["b.both"] = json!({"operation": "both", "source": "g"});
    document["dependencies"]["e"] = json!({"operation": "both"});
    let text = document.to_string();
    let candidate = admitted(&text);
    for (named, fallback) in [
        ("realized", OperationRole::Realized),
        ("consumed", OperationRole::Consumed),
        ("both", OperationRole::Both),
    ] {
        let roles = Roles::new(&candidate, fallback);
        let args = ["--check-as", named, "-F", "json"];
        let out = Files::new(&text, &text).ob("compat", &args);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        for (key, role) in [
            ("bound", OperationRole::Realized),
            ("used", OperationRole::Consumed),
            ("both", OperationRole::Both),
            ("neither", fallback),
        ] {
            let operation = candidate.operation(key).unwrap();
            assert_eq!(roles.get(&operation), role, "{key} --check-as {named}");
            assert_eq!(roles.undeclared(&operation), key == "neither");
            let words = match role {
                OperationRole::Realized => json!(["realized"]),
                OperationRole::Consumed => json!(["consumed"]),
                OperationRole::Both => json!(["realized", "consumed"]),
            };
            let mut rows = report["operations"].as_array().unwrap().iter();
            let row = rows.find(|row| row["operation"] == key).unwrap();
            assert_eq!(row["checkedAs"], words, "{key} --check-as {named}");
        }
    }
}

// ---- The patch ob merge reports

/// A change: its operation, its pointer and its value's tokens as spelled,
/// without the report's layout. No string here holds whitespace.
type Listed = (String, String, Option<String>);
fn tokens(value: &str) -> String {
    value.split_whitespace().collect()
}
fn merged(files: &Files) -> Vec<Listed> {
    let out = files.ob("merge", &["--theirs", "-F", "json"]);
    assert_eq!(out.status.code(), Some(0));
    let report = JsonValue::parse(&out.stdout).unwrap();
    let patch = report.get("patch").unwrap();
    (patch.elements().unwrap())
        .map(|change| {
            let text = |name: &str| change.get(name).unwrap().as_str().unwrap().into_owned();
            let value = change.get("value").map(|value| tokens(&value.text()));
            (text("op"), text("path"), value)
        })
        .collect()
}
fn compared(before: &str, after: &str) -> Result<Vec<Change>, TooLarge> {
    differences(admitted(before).document(), admitted(after).document())
}
fn listed(before: &str, after: &str) -> Vec<Listed> {
    (compared(before, after).unwrap().iter())
        .map(|c| {
            let value = c.new.as_ref().map(|new| tokens(&new.text()));
            (c.op.to_owned(), c.pointer.clone(), value)
        })
        .collect()
}
fn change(op: &str, pointer: &str, value: Option<&str>) -> Listed {
    (op.into(), pointer.into(), value.map(str::to_owned))
}

#[test]
fn merge_reports_the_changes_between_its_documents() {
    let ours = r##"{"openbindings":"0.2.0","schemas":{"T":{"type":"string"}},"operations":{
        "get":{"input":{"type":"string"},"output":{"$ref":"#/schemas/T"},
            "x-d":{"a/b":1,"m~n":2.0,"":[1,2],"gone":true,"same":1e2}}}}"##;
    let from = r##"{"openbindings":"0.2.0","operations":{
        "get":{"x-d":{"same":100.0,"m~n":2,"":[2,1],"a/b":10000000000000000000000001,"~1":null},
            "output":{"$ref":"#/schemas/T"},"input":{"type":"number"}},
        "put":{"x-n":1.50}},"schemas":{"T":{"type":"number"}}}"##;
    let files = Files::new(ours, from);
    let patch = merged(&files);
    let large = "10000000000000000000000001";
    assert_eq!(
        patch,
        [
            change("replace", "/operations/get/input/type", Some(r#""number""#)),
            change("replace", "/operations/get/x-d/a~1b", Some(large)),
            change("replace", "/operations/get/x-d/", Some("[2,1]")),
            change("remove", "/operations/get/x-d/gone", None),
            change("add", "/operations/get/x-d/~01", Some("null")),
            change("add", "/operations/put", Some(r#"{"x-n":1.50}"#)),
            change("replace", "/schemas/T/type", Some(r#""number""#)),
        ]
    );
    let written = files.ours();
    assert_eq!(listed(ours, &written), patch);

    // The result says what the other document says, in another layout and
    // order.
    assert_eq!(merged(&files), []);
    assert_eq!(files.ours(), written);
    assert_eq!(listed(&written, from), []);

    // One edit by hand since is the one change.
    let edited = Document::parse(&written)
        .unwrap()
        .set("/operations/put/x-n", &JsonValue::parse("1.51").unwrap())
        .unwrap();
    let edited = String::from_utf8(edited.as_bytes().to_vec()).unwrap();
    let back = change("replace", "/operations/put/x-n", Some("1.50"));
    assert_eq!(listed(&edited, from), [back]);
}

/// Past the limit both name the same change, and merge writes nothing.
#[test]
fn merge_refuses_at_the_change_that_passes_the_limit() {
    let name = "n".repeat(1 << 20);
    let document = |input: &str, n: u8| {
        let members: Vec<_> = (0..70).map(|i| format!(r#""k{i}":{n}"#)).collect();
        let members = members.join(",");
        format!(
            r#"{{"openbindings":"0.2.0","operations":{{"get":{{"input":{{"type":"{input}"}},"x-d":{{"{name}":{{{members}}}}}}}}}}}"#
        )
    };
    let (ours, from) = (document("string", 1), document("number", 2));
    let files = Files::new(&ours, &from);
    let out = files.ob("merge", &["--theirs", "-F", "json"]);
    assert_eq!(out.status.code(), Some(2));
    let refused = compared(&ours, &from).err().unwrap();
    // Compared without printing the name.
    assert!(refused.pointer == format!("/operations/get/x-d/{name}/k63"));
    let said = format!(
        "error: the differences exceed the 64 MiB report memory limit at {}. Compare fewer entries at a time\n",
        refused.pointer
    );
    assert!(out.stderr == said.as_bytes());
    assert!(out.stdout.is_empty());
    assert!(files.ours() == ours);
}

/// The shared crate depends on the SDK's document model and comparison alone:
/// no argument parser, network stack or async runtime. Cargo.lock records its
/// dependencies of every kind and target.
#[test]
fn the_shared_crate_depends_on_the_sdk_alone() {
    let package = (include_str!("../Cargo.lock").split("[[package]]"))
        .find(|package| package.contains("name = \"ob-compat\""))
        .unwrap();
    let (_, dependencies) = package.split_once("dependencies = [").unwrap();
    let names: Vec<_> = dependencies.split('"').skip(1).step_by(2).collect();
    assert_eq!(names, ["openbindings", "openbindings-schema-comparison"]);
}
