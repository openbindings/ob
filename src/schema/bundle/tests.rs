use super::*;
use crate::obi::Loaded;
use crate::schema::{guard, inventory::Inventory};
use crate::values::{Outcome, Side};
use std::collections::HashMap;

const DATE: &str = "https://schemas.example.com/common/date.json";

fn load(s: &str) -> Loaded {
    crate::obi::Versioned::from_bytes(s.as_bytes().to_vec())
        .loaded("tasks.obi.json")
        .unwrap_or_else(|e| panic!("{}", e.text()))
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
        let change = plan(doc, &[], |uri| {
            requests.push(uri.to_owned());
            Ok(body.as_bytes().to_vec())
        })
        .unwrap();
        assert_eq!(requests, [DATE]);
        assert_eq!(change.summary, format!("embedded {DATE} as schemas/date"));
        assert!(guard::check(&before, &change).unwrap().is_empty());
        let proof = checked(&change.doc);
        let value =
            JsonValue::parse(r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#).unwrap();
        assert!(matches!(
            Side::output(&proof.operation("listTasks").unwrap()).check(&value, &proof),
            Outcome::Satisfies
        ));
        let refs = Inventory::read(&change.doc).unwrap();
        assert_eq!(refs.uris, Vec::<String>::new());
        assert_eq!(
            refs.named("date").next().unwrap().pointer(),
            "/schemas/Task/properties/dueDate/$ref"
        );
        assert_eq!(
            refs.named("date")
                .next()
                .unwrap()
                .reference
                .spelling
                .as_deref(),
            Some(DATE)
        );
        let noop = plan(&change.doc, &[], |_| panic!("unexpected GET")).unwrap();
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
            &mut out,
            &mut err,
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
        )
        .unwrap();
        assert_eq!(out, response.as_bytes());
    }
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
        &["https://EX.test/a/./main.json#"],
        |uri| {
            Ok(bodies
                .remove(uri)
                .unwrap_or_else(|| panic!("unexpected GET {uri}"))
                .as_bytes()
                .to_vec())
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
            .as_str(),
        Some("https://EX.test/a/main.json")
    );
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/main-2/$defs/child/$id")
            .unwrap()
            .as_str(),
        Some("sub/own.json")
    );
    assert_eq!(
        candidate
            .doc
            .value()
            .at("/schemas/peer/$id")
            .unwrap()
            .as_str(),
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
        let c = plan(&input, &[], |_| Ok(body.as_bytes().to_vec())).unwrap();
        checked(&c.doc);
        assert_eq!(
            c.doc.value().at("/schemas/file/$id").unwrap().as_str(),
            Some("https://host/a/file.json")
        );
    }
    let err = plan(&input, &[], |_| Ok(br#"{"$id":"other.json"}"#.to_vec()))
        .err()
        .unwrap();
    assert_eq!(err.status.code(), 3);
}

#[test]
fn nested_resources_discovered_in_a_copy_are_not_fetched_again() {
    let input=Document::parse(r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"anyOf":[{"$ref":"https://test/r"},{"$ref":"https://test/n#name"}]}}}}"##).unwrap();
    let c = plan(&input, &[], |uri| {
        assert_eq!(uri, "https://test/r");
        Ok(br##"{"$defs":{"nested":{"$id":"n","$anchor":"name","$ref":"#name"}}}"##.to_vec())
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
        let error = plan(&doc, &[], |uri| match uri {
            "https://test/a" => Ok(br#"{"$ref":"./b"}"#.to_vec()),
            "https://test/b" if body == "HTTP 404" => {
                Err(Error::trouble(format!("{uri} answered HTTP 404")))
            }
            "https://test/b" => Ok(body.as_bytes().to_vec()),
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
    let c=plan(&doc,&[],|_|Ok(br##"{"$schema":"https://json-schema.org/draft/2020-12/schema#","const":{"$schema":"urn:opaque","$id":"http://opaque/","$ref":"unfetched"},"x-number":123456789012345678901234567890.00}"##.to_vec())).unwrap();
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
        let c = plan(before.validation.document().unwrap(), &[], |_| {
            Ok(b"{}".to_vec())
        })
        .unwrap();
        let result = guard::check(&before, &c);
        if draft {
            let warnings = result.unwrap();
            assert_eq!(warnings.len(), 1);
            assert!(
                warnings[0].starts_with("warning: tasks.obi.json:")
                    && warnings[0].contains("OBI-12")
                    && warnings[0].contains("/operations/o/input/$ref")
            );
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status.code(), 3);
            assert!(
                error.message.contains("OBI-12")
                    && error.lines[0].contains("/operations/o/input/$ref")
            );
        }
    }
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
        let change = plan(doc, &[], |_| {
            Ok(br#"{"type":"number","minimum":123456789012345678901234567890.00}"#.to_vec())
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
            &mut out,
            &mut err,
        )
        .unwrap();
        let report = JsonValue::parse(&out).unwrap();
        assert_eq!(report.get("applied").unwrap().as_bool(), Some(!dry));
        let patch = report.get("patch").unwrap();
        assert_eq!(patch.elements().unwrap().len(), 2);
        let mut replay = doc.clone();
        for op in patch.elements().unwrap() {
            assert_eq!(op.get("op").unwrap().as_str(), Some("add"));
            replay = replay
                .set(
                    op.get("path").unwrap().as_str().unwrap(),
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
            previous_patch = Some(patch.text().to_owned());
            assert_eq!(std::fs::read(&path).unwrap(), src.as_bytes());
            assert!(err.is_empty());
        } else {
            assert_eq!(previous_patch.as_deref(), Some(patch.text()));
            assert_eq!(std::fs::read(&path).unwrap(), candidate.as_bytes());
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
    let bundled = plan(&original, &[OUTER], |uri| {
        Ok(bodies[uri].as_bytes().to_vec())
    })
    .unwrap()
    .doc;
    check(&bundled, &ExternalSchemas::default());
    let edited = load(std::str::from_utf8(bundled.as_bytes()).unwrap());
    let renamed = crate::schema::rename::plan(&edited, &bundled, "inner", "Value").unwrap();
    assert!(guard::check(&edited, &renamed).unwrap().is_empty());
    check(&renamed.doc, &ExternalSchemas::default());
    assert_eq!(
        renamed
            .doc
            .value()
            .at("/schemas/outer/$dynamicRef")
            .unwrap()
            .as_str(),
        Some("../base/inner#item")
    );
    assert_eq!(
        renamed
            .doc
            .value()
            .at("/schemas/Value/$id")
            .unwrap()
            .as_str(),
        Some(INNER)
    );
}
