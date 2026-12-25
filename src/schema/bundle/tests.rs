use super::*;
use crate::obi::Loaded;
use crate::output::Warnings;
use crate::schema::{guard, inventory::Inventory};
use crate::values::{Outcome, Side};
use std::collections::HashMap;

const DATE: &str = "https://schemas.example.com/common/date.json";

fn load(s: &str) -> Loaded {
    crate::obi::Versioned::from_bytes(s.as_bytes().to_vec())
        .loaded("tasks.obi.json")
        .unwrap_or_else(|e| panic!("{}", e.text()))
}
/// A response served from the URI requested, with no redirect.
fn at(uri: &str, body: impl AsRef<[u8]>) -> Result<Fetched> {
    Ok(Fetched {
        uri: uri.to_owned(),
        bytes: body.as_ref().to_vec(),
    })
}

fn checked(doc: &Document) -> openbindings::ConformantDocument {
    doc.validate()
        .unwrap()
        .conformant()
        .expect("conformant document")
}

#[test]
fn j18_fetches_the_resolved_uri_preserves_every_reference_and_decides_the_value() {
    let original = include_str!("../../../tests/fixtures/validate/tasks.obi.json").replace(
        "\"done\": { \"type\": \"boolean\" }", &format!("\"done\": {{ \"type\": \"boolean\" }},\n        \"dueDate\": {{ \"$ref\": \"{DATE}\" }}")
    );
    let before = load(&original);
    let doc = before.validation.document().unwrap();
    let response = include_str!("../../../tests/fixtures/schema/date.json");
    let response_without_id = response
        .lines()
        .filter(|l| !l.contains("\"$id\""))
        .collect::<Vec<_>>()
        .join("\n");
    for body in [response, &response_without_id] {
        let mut requests = Vec::new();
        let change = plan(doc, "tasks.obi.json", &[], |uri| {
            requests.push(uri.to_owned());
            at(uri, body)
        })
        .unwrap();
        assert_eq!(requests, [DATE]);
        assert_eq!(
            change.summary(crate::output::Tense::Done),
            format!("embedded {DATE} as schemas/date")
        );
        assert!(guard::check(&before, &change).unwrap().is_empty());
        let proof = checked(&change.doc);
        let value =
            JsonValue::parse(r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#).unwrap();
        assert!(matches!(
            Side::output(&proof.operation("listTasks").unwrap(), 1).check(&value, &proof),
            Outcome::Satisfies
        ));
        let refs = Inventory::read(&change.doc).unwrap();
        assert_eq!(refs.uris, Vec::<String>::new());
        let (references, _) = crate::schema::known_references(&change.doc);
        let into_date: Vec<_> = references
            .iter()
            .filter(|r| crate::schema::reached(r).as_deref() == Some("date"))
            .map(|r| (r.location.pointer.as_str(), r.spelling.as_deref()))
            .collect();
        assert_eq!(
            into_date,
            [(Some("/schemas/Task/properties/dueDate/$ref"), Some(DATE))]
        );
        let noop = plan(&change.doc, "tasks.obi.json", &[], |_| {
            panic!("unexpected GET")
        })
        .unwrap();
        assert!(noop.patch.is_empty());

        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = dir.path().join("tasks.obi.json");
        std::fs::write(&path, &original).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        super::super::edit::finish(
            &before,
            change,
            path.to_str().unwrap(),
            false,
            false,
            (&mut out, &mut err),
            &Warnings::default(),
        )
        .unwrap();
        assert!(out.is_empty());
        assert_eq!(err, format!("embedded {DATE} as schemas/date\n").as_bytes());
        let saved = load(&std::fs::read_to_string(path).unwrap());
        super::super::display::show(
            &saved,
            saved.validation.document().unwrap(),
            "date",
            true,
            &mut out,
            &Warnings::default(),
        )
        .unwrap();
        assert_eq!(out, response.as_bytes());
    }
}

/// A copy embedded in a document on one line goes on that line, with no
/// whitespace of its own, and so do the $id and the alias ob gives it; every
/// other byte stays (choice 76).
#[test]
fn a_copy_embedded_in_a_document_on_one_line_stays_on_it() {
    const SERVED: &str = "https://test/served.json";
    let reference = format!(r##"{{"$ref":"{DATE}"}}"##);
    for (schemas, embedded) in [
        ("", r#""schemas":{"#),
        (
            r#","schemas":{"T": { "type": "string" }}"#,
            r#""schemas":{"T": { "type": "string" },"#,
        ),
    ] {
        let original = format!(
            "{{\"openbindings\":\"0.2.0\",\"operations\":{{\"a\":{{\"input\":{reference}}}}}{schemas}}}\n"
        );
        let before = load(&original);
        let doc = before.validation.document().unwrap();
        let change = plan(doc, "one.json", &[], |_| {
            Ok(Fetched {
                uri: SERVED.to_owned(),
                bytes: b"{\n  \"type\": \"string\",\n  \"enum\": [ 1.0, \"a b\" ]\n}\n".to_vec(),
            })
        })
        .unwrap();
        let bytes = change.doc.as_bytes();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(
            text,
            format!(
                r##"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{reference}}}}},{embedded}"date":{{"$id":"{DATE}","$ref":"{SERVED}"}},"served":{{"$id":"{SERVED}","type":"string","enum":[1.0,"a b"]}}}}}}"##
            ) + "\n"
        );
        assert!(guard::check(&before, &change).unwrap().is_empty());
    }
}

/// Choice 72: bundle reads external as ob validate does, a schema neither the
/// document nor ob holds. A reference to a JSON Schema meta-schema ob holds,
/// even through a fragment that identifies nothing, is left as it is and
/// never fetched; a fetched copy's reference to one is not followed into the
/// document; and one named as <uri> is not an external schema.
#[test]
fn meta_schema_references_are_held_not_external() {
    const REAL: &str = "https://test/real.json";
    const OTHER: &str = "https://test/other.json";
    const META: [&str; 4] = [
        "https://json-schema.org/draft/2020-12/schema",
        "https://json-schema.org/draft/2020-12/meta/validation#/$defs/simpleTypes",
        "http://json-schema.org/draft-07/schema#",
        "https://json-schema.org/draft/2020-12/schema#/nope",
    ];
    let document = |uris: &[&str]| {
        let refs: Vec<_> = uris
            .iter()
            .map(|uri| format!(r#"{{"$ref":"{uri}"}}"#))
            .collect();
        Document::parse(format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{{"anyOf":[{}]}}}}}}}}"#,
            refs.join(",")
        ))
        .unwrap()
    };
    let doc = document(&[&META[..], &[REAL, OTHER]].concat());
    assert_eq!(Inventory::read(&doc).unwrap().uris, [REAL, OTHER]);
    let mut requests = Vec::new();
    let change = plan(&doc, "tasks.obi.json", &[REAL], |uri| {
        requests.push(uri.to_owned());
        at(uri, format!(r#"{{"$ref":"{}","type":"object"}}"#, META[0]))
    })
    .unwrap();
    assert_eq!(requests, [REAL]);
    assert_eq!(
        change.summary(crate::output::Tense::Done),
        format!("embedded {REAL} as schemas/real")
    );
    for meta in META {
        let error = plan(&doc, "tasks.obi.json", &[meta], |uri| {
            panic!("unexpected GET {uri}")
        })
        .err()
        .unwrap();
        assert_eq!(error.status.code(), 2);
        // The ones it references are listed, as names are (R4).
        assert_eq!(
            error.message,
            format!(
                "{} is not an external schema the document references; it references 2 external schemas",
                crate::json::quoted(meta)
            )
        );
        assert_eq!(
            error.lines,
            [
                format!("  {REAL}"),
                format!("  {OTHER}"),
                "hint: select one of the referenced schema URIs".to_owned()
            ]
        );
    }
    let held = plan(&document(&META), "tasks.obi.json", &[], |uri| {
        panic!("unexpected GET {uri}")
    })
    .unwrap();
    assert!(held.patch.is_empty());
}

#[test]
fn partial_bundle_follows_nested_ids_and_anchors_across_existing_resources_and_cycles() {
    let src = r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://EX.test/a/main.json#entry"}}},"schemas":{
     "main":false,"Existing":{"$id":"https://EX.test/owned","$ref":"other/leaf.json"},
     "Unselected":{"$ref":"https://EX.test/never"}}}"##;
    let before = load(src);
    let mut bodies = HashMap::from([
        (
            "https://EX.test/a/main.json",
            r##"{"$anchor":"entry","$defs":{"child":{"$id":"sub/own.json","allOf":[{"$ref":"../../owned"},{"$ref":"../peer.json#p"}]}},"const":{"$ref":"https://EX.test/opaque"}}"##,
        ),
        (
            "https://EX.test/a/peer.json",
            r##"{"$id":"https://EX.test/a/./peer.json#","$anchor":"p","$ref":"main.json#entry"}"##,
        ),
        ("https://EX.test/other/leaf.json", "false"),
    ]);
    let candidate = plan(
        before.validation.document().unwrap(),
        "tasks.obi.json",
        &["https://EX.test/a/./main.json#"],
        |uri| {
            at(
                uri,
                bodies
                    .remove(uri)
                    .unwrap_or_else(|| panic!("unexpected GET {uri}")),
            )
        },
    )
    .unwrap();
    assert!(bodies.is_empty());
    checked(&candidate.doc);
    assert!(guard::check(&before, &candidate).unwrap().is_empty());
    let refs = Inventory::read(&candidate.doc).unwrap();
    assert_eq!(refs.uris, ["https://EX.test/never"]);
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/main-2/$id")
            .unwrap()
            .as_str()
            .as_deref(),
        Some("https://EX.test/a/main.json")
    );
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/main-2/$defs/child/$id")
            .unwrap()
            .as_str()
            .as_deref(),
        Some("sub/own.json")
    );
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/peer/$id")
            .unwrap()
            .as_str()
            .as_deref(),
        Some("https://EX.test/a/./peer.json#")
    );
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/leaf/allOf/0")
            .unwrap()
            .as_bool(),
        Some(false)
    );
}

#[test]
fn relative_root_ids_keep_their_retrieval_identity_when_embedded() {
    let input=Document::parse(r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://host/a/file.json"}}}}"#).unwrap();
    for id in ["file.json", "./file.json#", "/a/file.json", "", "#"] {
        let body = format!(
            r##"{{"$id":{},"$defs":{{"t":true}},"$ref":"#/$defs/t"}}"##,
            json::quoted(id)
        );
        let c = plan(&input, "tasks.obi.json", &[], |uri| at(uri, &body)).unwrap();
        checked(&c.doc);
        assert_eq!(
            c.doc
                .value()
                .at("/schemas/file/$id")
                .unwrap()
                .as_str()
                .as_deref(),
            Some("https://host/a/file.json")
        );
    }
    let err = plan(&input, "tasks.obi.json", &[], |uri| {
        at(uri, br#"{"$id":"other.json"}"#)
    })
    .err()
    .unwrap();
    assert_eq!(err.status.code(), 3);
}

#[test]
fn nested_resources_discovered_in_a_copy_are_not_fetched_again() {
    let input=Document::parse(r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"anyOf":[{"$ref":"https://test/r"},{"$ref":"https://test/n#name"}]}}}}"##).unwrap();
    let c = plan(&input, "tasks.obi.json", &[], |uri| {
        assert_eq!(uri, "https://test/r");
        at(
            uri,
            br##"{"$defs":{"nested":{"$id":"n","$anchor":"name","$ref":"#name"}}}"##,
        )
    })
    .unwrap();
    assert!(Inventory::read(&c.doc).unwrap().uris.is_empty());
    checked(&c.doc);
}

#[test]
fn late_fetch_identifier_dialect_and_json_failures_leave_the_original_exact() {
    let input =
        r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/a"}}}}"##;
    let doc = Document::parse(input).unwrap();
    for (body, expected, fragment) in [
        (r#"{"$id":"https://OTHER.test/b"}"#, 3, "$id"),
        (r#"{"$id":"https://test/B"}"#, 3, "$id"),
        (r#"{"$id":"https://test/b#anchor"}"#, 3, "$id"),
        (
            r#"{"$defs":{"s":{"$schema":"http://json-schema.org/draft-07/schema#"}}}"#,
            3,
            "OBI-09",
        ),
        (r#"{"$ref":"a","$ref":"b"}"#, 2, "repeated"),
        ("null", 2, "object or a boolean"),
        ("{", 2, "cannot read schema"),
        ("HTTP 404", 2, "HTTP 404"),
    ] {
        let error = plan(&doc, "tasks.obi.json", &[], |uri| match uri {
            "https://test/a" => at(uri, br#"{"$ref":"./b"}"#),
            "https://test/b" if body == "HTTP 404" => {
                Err(Error::trouble(format!("{uri} answered HTTP 404")))
            }
            "https://test/b" => at(uri, body),
            _ => panic!("unexpected request"),
        })
        .err()
        .expect("refused");
        assert_eq!(error.status.code(), expected);
        assert!(
            error.message.contains("https://test/b") && error.message.contains(fragment),
            "{}",
            error.message
        );
        assert_eq!(doc.as_bytes(), input.as_bytes());
    }
}

#[test]
fn opaque_dialect_names_pass_and_empty_fragment_dialect_is_allowed() {
    let doc = Document::parse(
        r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/ok"}}}}"#,
    )
    .unwrap();
    let c=plan(&doc, "tasks.obi.json",&[],|uri|at(uri, br##"{"$schema":"https://json-schema.org/draft/2020-12/schema#","const":{"$schema":"urn:opaque","$id":"http://opaque/","$ref":"unfetched"},"x-number":123456789012345678901234567890.00}"##)).unwrap();
    checked(&c.doc);
    assert_eq!(
        c.doc.value().at("/schemas/ok/x-number").unwrap().text(),
        "123456789012345678901234567890.00"
    );
}

#[test]
fn guard_rejects_newly_broken_rules_and_warns_for_additional_violations() {
    let src = r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/missing#absent"}}},"schemas":{"local":true}}"##;
    for draft in [false, true] {
        let s = if draft {
            src.replace("\"local\":true", r##""local":{"$ref":"#already-missing"}"##)
        } else {
            src.into()
        };
        let before = load(&s);
        let c = plan(
            before.validation.document().unwrap(),
            "tasks.obi.json",
            &[],
            |uri| at(uri, b"{}"),
        )
        .unwrap();
        let result = guard::check(&before, &c);
        if draft {
            let warnings = crate::output::lines(&result.unwrap());
            assert_eq!(warnings.len(), 1);
            assert!(
                warnings[0].starts_with("warning: tasks.obi.json:")
                    && warnings[0].contains("OBI-12")
                    && warnings[0].contains("/operations/o/input/$ref")
            );
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status.code(), 3);
            // Review rv-schema m7: the draft's form of the guard's refusal.
            let (first, findings) = error.message.split_once('\n').unwrap();
            assert_eq!(
                first,
                "the bundle introduces a violation of OBI-12, a rule the document met, so nothing was written"
            );
            assert!(findings.starts_with("  tasks.obi.json:"));
            assert!(findings.contains("/operations/o/input/$ref"));
        }
    }
}

/// Choice 76: the bundle's report carries each warning it prints, a finding's
/// hint apart from it, and an example's problems as its details.
#[test]
fn the_report_carries_every_warning_the_bundle_printed() {
    let report = |before: &Loaded, change: Change| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        super::super::edit::finish(
            before,
            change,
            "tasks.obi.json",
            true,
            true,
            (&mut out, &mut err),
            &Warnings::default(),
        )
        .unwrap();
        let found = crate::warnings::check(&out, &err);
        (found, out, err)
    };
    let draft = load(
        r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/missing#absent"}}},"schemas":{"local":{"$ref":"#already-missing"}}}"##,
    );
    let change = plan(
        draft.validation.document().unwrap(),
        "tasks.obi.json",
        &[],
        |uri| at(uri, b"{}"),
    )
    .unwrap();
    let (found, ..) = report(&draft, change);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("OBI-12") && found[0].ends_with("(at /operations/o/input/$ref)"),
        "{found:?}"
    );
    // A field the specification does not define, beside one it did not
    // either: the finding, and the hint that follows its line.
    let draft = load(r#"{"openbindings":"0.2.0","operations":{},"owner":1}"#);
    let doc = draft.validation.document().unwrap();
    let mut change = Change::new(doc.set("/team", &JsonValue::boolean(true)).unwrap());
    change.patch = vec![crate::json::Json::Bool(true)];
    let (found, _, err) = report(&draft, change);
    assert_eq!(found.len(), 1, "{found:?}");
    let err = String::from_utf8(err).unwrap();
    assert!(
        err.ends_with("(at /team)\nhint: a field of your own is an extension, named with x- (spec §12), such as /x-team\n"),
        "{err}"
    );
    let conformant = load(
        r##"{"openbindings":"0.2.0","operations":{"op":{"input":{"$ref":"#/schemas/Slot"},"examples":{"e":{"input":"old"}}}},"schemas":{"Slot":{"const":"old"}}}"##,
    );
    let doc = conformant.validation.document().unwrap();
    let mut change = Change::new(
        doc.set("/schemas/Slot", &JsonValue::boolean(false))
            .unwrap(),
    );
    change.patch = vec![crate::json::Json::Bool(true)];
    let (found, out, _) = report(&conformant, change);
    assert_eq!(
        found,
        [
            "example e of op: the bundle changed the schema for its input value, which now fails the input schema"
        ]
    );
    let report = JsonValue::parse(&out).unwrap();
    assert_eq!(
        report
            .at("/warnings/0/details/0")
            .unwrap()
            .as_str()
            .as_deref(),
        Some("tasks.obi.json:1:104: false: no value is allowed here (at /)")
    );
}

#[test]
fn dry_run_and_apply_emit_replayable_exact_patch_including_a_missing_schemas_map() {
    let src = r##"{"openbindings":"0.2.0","operations":{"op":{"output":{"$ref":"https://test/number.json"}}}}"##;
    let original = load(src);
    let doc = original.validation.document().unwrap();
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = dir.path().join("tasks.obi.json");
    std::fs::write(&path, src).unwrap();
    let mut previous_patch = None;
    for dry in [true, false] {
        let change = plan(doc, "tasks.obi.json", &[], |uri| {
            at(
                uri,
                br#"{"type":"number","minimum":123456789012345678901234567890.00}"#,
            )
        })
        .unwrap();
        let candidate = change.doc.clone();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        super::super::edit::finish(
            &original,
            change,
            path.to_str().unwrap(),
            dry,
            true,
            (&mut out, &mut err),
            &Warnings::default(),
        )
        .unwrap();
        let report = JsonValue::parse(&out).unwrap();
        assert_eq!(report.get("applied").unwrap().as_bool(), Some(!dry));
        let patch = report.get("patch").unwrap();
        assert_eq!(patch.elements().unwrap().len(), 2);
        let mut replay = doc.clone();
        for op in patch.elements().unwrap() {
            assert_eq!(op.get("op").unwrap().as_str().as_deref(), Some("add"));
            replay = replay
                .set(
                    op.get("path").unwrap().as_str().as_deref().unwrap(),
                    &op.get("value").unwrap().to_owned(),
                )
                .unwrap();
        }
        assert_eq!(replay.value().semantic_eq(candidate.value()), Some(true));
        assert_eq!(
            replay.value().at("/schemas/number/minimum").unwrap().text(),
            "123456789012345678901234567890.00"
        );
        if dry {
            previous_patch = Some(patch.text().into_owned());
            assert_eq!(std::fs::read(&path).unwrap(), src.as_bytes());
            // A dry run says what it would embed (choice 74; STYLE S10).
            assert_eq!(
                err,
                b"would embed https://test/number.json as schemas/number\n"
            );
        } else {
            assert_eq!(previous_patch.as_deref(), Some(&*patch.text()));
            assert_eq!(std::fs::read(&path).unwrap(), &*candidate.as_bytes());
            assert_eq!(
                err,
                b"embedded https://test/number.json as schemas/number\n"
            );
        }
    }
}

#[test]
fn dynamic_scope_has_the_same_verdicts_with_supplied_embedded_and_renamed_resources() {
    use openbindings::{ExternalSchema, ExternalSchemas, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;

    const OUTER: &str = "https://schemas.test/overlay/outer";
    const INNER: &str = "https://schemas.test/base/inner";
    let external = [
        (
            OUTER,
            r##"{"$defs":{"override":{"$dynamicAnchor":"item","type":"string"}},"$dynamicRef":"../base/inner#item"}"##,
        ),
        (
            INNER,
            r#"{"$id":"https://schemas.test/base/inner","$dynamicAnchor":"item","type":"integer"}"#,
        ),
    ];
    let original = Document::parse(
        r##"{
        "openbindings":"0.2.0","operations":{
            "scoped":{"input":{"$ref":"https://schemas.test/overlay/outer"}},
            "direct":{"input":{"$ref":"https://schemas.test/base/inner#item"}}
        }}"##,
    )
    .unwrap();
    let supplied = ExternalSchemas::new(external.map(|(uri, body)| ExternalSchema {
        uri: uri.into(),
        document: JsonValue::parse(body).unwrap(),
    }))
    .unwrap();
    let check = |doc: &Document, resources: &ExternalSchemas| {
        let proof = checked(doc);
        for (op, string_satisfies) in [("scoped", true), ("direct", false)] {
            let input = proof.operation(op).unwrap().input().unwrap();
            let prepared = input.prepare(&DefaultEvaluator::new(), resources).unwrap();
            for (value, expect) in [(r#""hello""#, string_satisfies), ("7", !string_satisfies)] {
                let outcome = prepared.evaluate(&JsonValue::parse(value).unwrap());
                assert!(
                    matches!(
                        (outcome, expect),
                        (ValueOutcome::Satisfies, true) | (ValueOutcome::Fails { .. }, false)
                    ),
                    "{op} with {value}"
                );
            }
        }
    };
    check(&original, &supplied);
    let bodies = HashMap::from(external);
    let bundled = plan(&original, "tasks.obi.json", &[OUTER], |uri| {
        at(uri, bodies[uri])
    })
    .unwrap()
    .doc;
    check(&bundled, &ExternalSchemas::default());
    // Renaming an embedded copy's key in the editor changes nothing else:
    // references keep resolving through its $id (ob bundle's page).
    let bytes = bundled.as_bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(text.matches("\"inner\":").count(), 1);
    let renamed = Document::parse(text.replace("\"inner\":", "\"Value\":")).unwrap();
    check(&renamed, &ExternalSchemas::default());
    assert_eq!(
        renamed
            .value()
            .at("/schemas/outer/$dynamicRef")
            .unwrap()
            .as_str()
            .as_deref(),
        Some("../base/inner#item")
    );
    assert_eq!(
        renamed
            .value()
            .at("/schemas/Value/$id")
            .unwrap()
            .as_str()
            .as_deref(),
        Some(INNER)
    );
}

/// Review rv-schema M1. After a redirect, a root without an absolute $id has
/// the URI that served it as its base (RFC 3986 §5.1.3). The copy is embedded
/// there and the requested URI becomes an alias of it, so every verdict holds.
#[test]
fn a_redirected_schema_keeps_the_served_base_behind_an_alias() {
    const MOVED: &str = "https://test/moved/x.json";
    const SERVED: &str = "https://test/v2/x.json";
    let src = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"get":{{"output":{{"$ref":"{MOVED}"}}}}}}}}"#
    );
    let before = load(&src);
    let doc = before.validation.document().unwrap();
    for root in ["", r#""$id":"x.json","#, r#""$id":"./x.json#","#] {
        let mut requests = Vec::new();
        let change = plan(doc, "tasks.obi.json", &[], |uri| {
            requests.push(uri.to_owned());
            match uri {
                MOVED => Ok(Fetched {
                    uri: SERVED.into(),
                    bytes: format!(
                        r#"{{{root}"type":"object","properties":{{"n":{{"$ref":"y.json"}}}}}}"#
                    )
                    .into_bytes(),
                }),
                "https://test/v2/y.json" => at(uri, r#"{"type":"integer"}"#),
                _ => panic!("unexpected GET {uri}"),
            }
        })
        .unwrap();
        assert_eq!(requests, [MOVED, "https://test/v2/y.json"]);
        assert_eq!(
            change.summary(crate::output::Tense::Done),
            format!(
                "embedded {MOVED} as schemas/x (served from {SERVED}, as schemas/x-2), https://test/v2/y.json as schemas/y"
            )
        );
        let at = |p: &str| change.doc.value().at(p).unwrap().text().into_owned();
        // The alias is written in ob's layout, as every embedded schema is.
        let alias = JsonValue::parse(format!(r#"{{"$id":"{MOVED}","$ref":"{SERVED}"}}"#)).unwrap();
        assert_eq!(
            change
                .doc
                .value()
                .at("/schemas/x")
                .unwrap()
                .to_owned()
                .semantic_eq(&alias),
            Some(true)
        );
        assert_eq!(at("/schemas/x-2/$id"), format!("\"{SERVED}\""));
        assert!(guard::check(&before, &change).unwrap().is_empty());
        let proof = checked(&change.doc);
        let side = Side::output(&proof.operation("get").unwrap(), 1);
        for (value, satisfies) in [(r#"{"n":7}"#, true), (r#"{"n":"seven"}"#, false)] {
            let outcome = side.check(&JsonValue::parse(value).unwrap(), &proof);
            assert_eq!(matches!(outcome, Outcome::Satisfies), satisfies, "{value}");
        }
    }
    // A relative $id that names the requested URI makes that URI the base.
    let change = plan(doc, "tasks.obi.json", &[], |_| {
        Ok(Fetched {
            uri: SERVED.into(),
            bytes: br#"{"$id":"../moved/x.json","type":"integer"}"#.to_vec(),
        })
    })
    .unwrap();
    assert_eq!(
        change.summary(crate::output::Tense::Done),
        format!("embedded {MOVED} as schemas/x")
    );
    // An absolute $id other than the requested URI is still refused.
    let error = plan(doc, "tasks.obi.json", &[], |_| {
        Ok(Fetched {
            uri: SERVED.into(),
            bytes: format!(r#"{{"$id":"{SERVED}"}}"#).into_bytes(),
        })
    })
    .err()
    .unwrap();
    assert_eq!(error.status.code(), 3);
    assert!(
        error
            .message
            .contains(&format!("{MOVED} (served from {SERVED})"))
    );
}

#[test]
fn a_redirect_to_a_schema_the_document_contains_adds_only_the_alias() {
    let src = r#"{"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":"https://test/latest"}}},
        "schemas":{"V2":{"$id":"https://test/v2","type":"integer"}}}"#;
    let before = load(src);
    let change = plan(
        before.validation.document().unwrap(),
        "tasks.obi.json",
        &[],
        |_| {
            Ok(Fetched {
                uri: "https://test/v2".into(),
                bytes: br#"{"type":"string"}"#.to_vec(),
            })
        },
    )
    .unwrap();
    assert_eq!(
        change.summary(crate::output::Tense::Done),
        "embedded https://test/latest as schemas/latest (served from https://test/v2, which the document contains)"
    );
    assert!(guard::check(&before, &change).unwrap().is_empty());
    assert!(Inventory::read(&change.doc).unwrap().uris.is_empty());
}

/// A pointer or plain name into the requested URI resolved against the served
/// copy. An alias carries no fragment of it, so bundling refuses.
#[test]
fn a_fragment_reference_through_a_redirect_is_refused() {
    let src = r##"{"openbindings":"0.2.0","operations":{"get":{"output":{"anyOf":[
        {"$ref":"https://test/moved/x.json"},{"$ref":"https://test/moved/x.json#/properties/n"}]}}}}"##;
    let doc = Document::parse(src).unwrap();
    let error = plan(&doc, "tasks.obi.json", &[], |_| {
        Ok(Fetched {
            uri: "https://test/v2/x.json".into(),
            bytes: br#"{"properties":{"n":true}}"#.to_vec(),
        })
    })
    .err()
    .unwrap();
    assert_eq!(error.status.code(), 3);
    assert_eq!(
        error.message,
        "https://test/moved/x.json redirects to https://test/v2/x.json, and an alias cannot carry a fragment to it, so nothing was written"
    );
    assert_eq!(
        error.lines,
        [
            r#"  "https://test/moved/x.json#/properties/n" (at /operations/get/output/anyOf/1/$ref)"#,
            "hint: point those references at https://test/v2/x.json instead, then bundle again",
        ]
    );
}

/// The hint names only URIs ob fetches, since bundling any other fails at
/// once (e2e9-security L14), and there is none where none is left.
#[test]
fn a_failed_uris_hint_names_only_others_ob_fetches() {
    let hints = |uris: &[&str]| {
        let refs: Vec<_> = uris
            .iter()
            .map(|uri| format!(r#"{{"$ref":"{uri}"}}"#))
            .collect();
        let src = format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{{"anyOf":[{}]}}}}}}}}"#,
            refs.join(",")
        );
        let doc = Document::parse(&src).unwrap();
        plan(&doc, "b.obi.json", &[], |uri| {
            Err(Error::trouble(format!("cannot fetch {uri}")))
        })
        .err()
        .unwrap()
        .lines
        .into_iter()
        .filter(|line| line.starts_with("hint: "))
        .collect::<Vec<_>>()
    };
    assert_eq!(
        hints(&[
            "ftp://test/x",
            "http://test/y",
            "file:///etc/hosts",
            "urn:x:y",
            "https://user@test/z"
        ]),
        ["hint: ob bundle b.obi.json http://test/y bundles the others that ob fetches"]
    );
    assert_eq!(
        hints(&["ftp://test/x", "file:///etc/hosts?key=private"]),
        [""; 0]
    );
}

/// Review rv-schema m1. Nothing is written when one URI fails, so the hint
/// names the others, leaving out any whose copy reaches the failed one.
#[test]
fn a_failed_uri_names_the_others_which_bundle_without_it() {
    let src = r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"anyOf":[
        {"$ref":"https://test/a"},{"$ref":"https://test/b"},{"$ref":"https://test/c"}]}}}}"#;
    let doc = Document::parse(src).unwrap();
    let error = plan(&doc, "my docs.json", &[], |uri| match uri {
        "https://test/a" => at(uri, r#"{"$ref":"c"}"#),
        "https://test/b" => at(uri, "true"),
        _ => Err(Error::trouble(format!("{uri} answered HTTP 500"))),
    })
    .err()
    .unwrap();
    assert_eq!(error.status.code(), 2);
    assert_eq!(error.message, "https://test/c answered HTTP 500");
    // Panel g16: each reference that needs it, the document's at its line,
    // column and pointer, then one inside a fetched schema, before the hint.
    assert_eq!(
        error.lines,
        [
            "  my docs.json:2:69 (at /operations/o/input/anyOf/2/$ref)",
            "  in the schema fetched from https://test/a (at /$ref)",
            "hint: ob bundle 'my docs.json' https://test/b bundles the others without it"
        ]
    );
    // A refusal of a fetched schema names the others the same way.
    let src = src.replace(r#""https://test/c""#, r#""https://test/c?key=private""#);
    let doc = Document::parse(&src).unwrap();
    let error = plan(&doc, "-", &[], |uri| {
        at(uri, r#"{"$id":"https://elsewhere.test/"}"#)
    })
    .err()
    .unwrap();
    assert_eq!(error.status.code(), 3);
    assert_eq!(
        error.message,
        r#"https://test/a declares the $id "https://elsewhere.test/", other than its URI, so nothing was written"#
    );
    assert_eq!(
        error.lines,
        [
            "  <stdin>:2:17 (at /operations/o/input/anyOf/0/$ref)",
            "hint: ask the publisher to set $id to the schema URI",
            "hint: ob bundle - '<uri>'... bundles the others without it"
        ]
    );
}

/// Panel g16 (Sonnet 7, Opus 8): a URI bundle could not fetch names each
/// reference that needs it, at the line, column and pointer the file has,
/// though a copy embedded before it moved the lines below it, and the
/// fetch's own hint still follows the details.
#[test]
fn a_failed_fetch_names_each_reference_where_the_file_has_it() {
    let src = r#"{
  "openbindings": "0.2.0",
  "schemas": {
    "Local": {"$ref": "https://test/a"}
  },
  "operations": {
    "o": {"input": {"$ref": "https://test/b"}, "output": {"$ref": "https://test/b#/x"}}
  }
}
"#;
    let doc = Document::parse(src).unwrap();
    let error = plan(&doc, "tasks.obi.json", &[], |uri| match uri {
        "https://test/a" => at(uri, r#"{"type":"string"}"#),
        _ => Err(Error::trouble(format!("{uri} asks for sign-in")).hint("fetch it another way")),
    })
    .err()
    .unwrap();
    assert_eq!(error.status.code(), 2);
    assert_eq!(error.message, "https://test/b asks for sign-in");
    assert_eq!(
        error.lines,
        [
            "  tasks.obi.json:7:29 (at /operations/o/input/$ref)",
            "  tasks.obi.json:7:67 (at /operations/o/output/$ref)",
            "hint: fetch it another way",
            "hint: ob bundle tasks.obi.json https://test/a bundles the others without it"
        ]
    );
}

/// Panel g16 (Sol 9): the refusal of a fetched schema's identifier names
/// the $id it declares, the value its publisher would correct.
#[test]
fn a_refused_identifier_is_named() {
    let doc = Document::parse(
        r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/s.json"}}}}"#,
    )
    .unwrap();
    for (served, body, declares) in [
        (
            "https://test/s.json",
            r#"{"$id":"leaf.json"}"#,
            r#"https://test/s.json declares the $id "leaf.json", other than its URI"#,
        ),
        (
            "https://test/s.json",
            r#"{"$id":7}"#,
            "https://test/s.json declares an $id that is not a string",
        ),
        (
            "https://test/moved/s.json",
            r#"{"$id":"https://test/other.json"}"#,
            r#"https://test/s.json (served from https://test/moved/s.json) declares the $id "https://test/other.json", other than its URI"#,
        ),
    ] {
        let error = plan(&doc, "tasks.obi.json", &[], |_| {
            Ok(Fetched {
                uri: served.to_owned(),
                bytes: body.as_bytes().to_vec(),
            })
        })
        .err()
        .unwrap();
        assert_eq!(error.status.code(), 3);
        assert_eq!(error.message, format!("{declares}, so nothing was written"));
        assert_eq!(
            error.lines,
            [
                "  tasks.obi.json:1:60 (at /operations/o/input/$ref)",
                "hint: ask the publisher to set $id to the schema URI"
            ]
        );
    }
}

/// Panel g16 (Opus 8): a <uri> the document does not reference is refused
/// as a name that identifies nothing (R4): the one it may have meant, or
/// those it references, past twenty the command that names them, which
/// ob validate is only for a conformant document.
#[test]
fn a_uri_the_document_does_not_reference_lists_those_it_does() {
    let document = |key: &str, n: usize| {
        let refs: Vec<_> = (0..n)
            .map(|i| format!(r#"{{"$ref":"https://test/s{i}.json"}}"#))
            .collect();
        Document::parse(format!(
            r#"{{"openbindings":"0.2.0","operations":{{"{key}":{{"input":{{"anyOf":[{}]}}}}}}}}"#,
            refs.join(",")
        ))
        .unwrap()
    };
    let refused = |doc: &Document, obi: &str, uri: &str| {
        let error = plan(doc, obi, &[uri], |uri| panic!("unexpected GET {uri}"))
            .err()
            .unwrap();
        assert_eq!(error.status.code(), 2);
        (error.message, error.lines)
    };
    let not = r#""https://test/other.json" is not an external schema the document references"#;
    let (message, lines) = refused(&document("o", 2), "t.json", "https://test/s1.jsn");
    assert_eq!(
        message,
        r#""https://test/s1.jsn" is not an external schema the document references"#
    );
    assert_eq!(lines, ["hint: did you mean https://test/s1.json?"]);
    assert_eq!(
        refused(&document("o", 0), "t.json", "https://test/other.json"),
        (
            format!("{not}; it references no external schemas"),
            vec!["hint: add a reference to the resource before bundling it".to_owned()]
        )
    );
    assert_eq!(
        refused(&document("o", 1), "t.json", "https://test/other.json"),
        (
            format!("{not}; it references 1 external schema"),
            vec![
                "  https://test/s0.json".to_owned(),
                "hint: select one of the referenced schema URIs".to_owned()
            ]
        )
    );
    assert_eq!(
        refused(&document("o", 21), "-", "https://test/other.json"),
        (
            format!("{not}; it references 21 external schemas"),
            vec!["hint: ob validate '<obi>' lists them".to_owned()]
        )
    );
    // A document that breaks a rule gets no ob validate list: every one.
    let (message, lines) = refused(&document("", 21), "t.json", "https://test/other.json");
    assert_eq!(message, format!("{not}; it references 21 external schemas"));
    assert_eq!(lines.len(), 22);
    assert_eq!(lines[20], "  https://test/s20.json");
}

/// Review rv-schema m2. An endless chain of references stops at the bound on
/// fetches, before the document byte limit, and nothing is written.
#[test]
fn an_endless_reference_chain_stops_at_the_fetch_bound() {
    let doc = Document::parse(
        r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/0"}}}}"#,
    )
    .unwrap();
    let mut n = 0;
    let error = plan(&doc, "tasks.obi.json", &[], |uri| {
        n += 1;
        let next = uri.rsplit('/').next().unwrap().parse::<usize>().unwrap() + 1;
        at(uri, format!(r#"{{"$ref":"{next}"}}"#))
    })
    .err()
    .unwrap();
    assert_eq!(n, MAX_FETCHES);
    assert_eq!(error.status.code(), 3);
    assert_eq!(
        error.message,
        format!(
            "bundling stops at {MAX_FETCHES} external schemas, the most one run fetches, so nothing was written"
        )
    );
    assert_eq!(
        error.lines,
        ["hint: name some of them to bundle fewer at a time: ob bundle tasks.obi.json '<uri>'..."]
    );
}

/// Review rv-schema m6. A finding inside an embedded copy has no line in any
/// file on disk: it names the URI the schema was fetched from, at a pointer
/// from that schema's root.
#[test]
fn a_refusal_inside_a_fetched_schema_names_where_it_came_from() {
    let src = r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://test/collide.json"}}},
        "schemas":{"Local":{"$id":"https://test/local"}}}"#;
    let before = load(src);
    let change = plan(
        before.validation.document().unwrap(),
        "tasks.obi.json",
        &[],
        |uri| at(uri, r#"{"$defs":{"Local":{"$id":"https://test/local"}}}"#),
    )
    .unwrap();
    let error = guard::check(&before, &change).unwrap_err();
    assert_eq!(error.status.code(), 3);
    let fetched: Vec<_> = error
        .message
        .lines()
        .filter(|line| line.contains("/$defs/Local/$id"))
        .collect();
    assert!(!fetched.is_empty(), "{}", error.message);
    for line in fetched {
        assert!(
            line.starts_with("  in the schema fetched from https://test/collide.json: OBI-13: ")
                && line.ends_with(" (at /$defs/Local/$id)"),
            "{line}"
        );
    }
    assert!(
        !error.message.contains("/schemas/collide"),
        "{}",
        error.message
    );
}

// Round two (e2e-provider): bundling priority.json beside a Priority schema
// created priority, a key differing only in case. It picks a key that does
// not, and the summary says why it is not the natural one.
#[test]
fn a_key_differing_only_in_case_from_one_the_document_has_is_not_created() {
    let uri = "https://schemas.example.com/priority.json";
    let original = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{{"$ref":"{uri}"}}}}}},"schemas":{{"Priority":{{"type":"integer"}}}}}}"#
    );
    let before = load(&original);
    let doc = before.validation.document().unwrap();
    let change = plan(doc, "tasks.obi.json", &[], |u| {
        at(u, format!(r#"{{"$id":"{uri}","enum":["low","high"]}}"#))
    })
    .unwrap();
    assert_eq!(
        change.summary(crate::output::Tense::Done),
        format!(
            "embedded {uri} as schemas/priority-2 (not priority, which differs only in case from Priority)"
        )
    );
    let schemas = change.doc.value().get("schemas").unwrap();
    assert!(schemas.get("priority").is_none());
    assert!(schemas.get("priority-2").is_some());
}

// Round two (e2e-newcomer): an embedded schema is written in ob's layout for
// its place, every token as fetched, so a formatted document stays formatted.
#[test]
fn an_embedded_schema_keeps_a_formatted_document_formatted() {
    let original = include_str!("../../../tests/fixtures/validate/tasks.obi.json").replace(
        "\"done\": { \"type\": \"boolean\" }",
        &format!("\"done\": {{ \"type\": \"boolean\" }},\n        \"dueDate\": {{ \"$ref\": \"{DATE}\" }}"),
    );
    let before = load(&original);
    let doc = before.validation.document().unwrap();
    assert_eq!(crate::documents::format(doc).unwrap(), original);
    let change = plan(doc, "tasks.obi.json", &[], |uri| {
        at(
            uri,
            format!(r#"{{"$schema":"https://json-schema.org/draft/2020-12/schema","$id":"{DATE}","type":"string","format":"date","x-n":1.0e1}}"#),
        )
    })
    .unwrap();
    let bytes = change.doc.as_bytes();
    let written = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(crate::documents::format(&change.doc).unwrap(), written);
    assert!(written.contains("\"format\": \"date\",\n      \"x-n\": 1.0e1\n"));
}

/// e2e6-ci F6. A schema whose embedding would pass the byte limit is
/// declined in the words ob help documents gives the limit, as every
/// change declines it, and nothing is written.
#[test]
fn an_embedding_past_the_byte_limit_is_declined_in_the_limits_words() {
    let pad = "x".repeat(crate::document_limits::BYTES / 2);
    let doc = crate::document_limits::document(format!(
        r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{{"$ref":"https://test/big"}}}}}},"x-pad":"{pad}"}}"#
    ))
    .unwrap();
    let body = format!(r#"{{"description":"{pad}"}}"#);
    let error = plan(&doc, "tasks.obi.json", &[], |uri| at(uri, &body))
        .err()
        .unwrap();
    assert_eq!(error.status.code(), 3);
    assert_eq!(
        error.text(),
        "the result would exceed the admission limit of 72 MiB (75,497,472 bytes); nothing was written\nhint: reduce the size of the document before applying the edit"
    );
}
