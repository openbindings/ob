//! The native implementation in process, directly and through design B's
//! service: valid, malformed, nonconformant, unsupported, limits and
//! diagnostic locations.
mod common;
use common::{FIXTURES, OPERATION, fixture};
use ob_host_trial::{
    b::service::Service,
    native::{
        self, Diagnostic, DocumentLimits, Implementation, Judged, VALIDATE_DOCUMENT, Validation,
    },
    shared::{APP_OBI, render},
};
use openbindings::{Conformance, Evidence};

fn judged(bytes: &[u8], limits: &DocumentLimits) -> Judged {
    match native::validate(bytes, limits) {
        Validation::Judged(judged) => judged,
        other => panic!("not judged: {other:?}"),
    }
}

fn defaults(name: &str) -> Judged {
    judged(&fixture(name), &DocumentLimits::ob_default())
}

/// (first rule, code, pointer) of each finding.
fn triples(judged: &Judged) -> Vec<(&'static str, &'static str, Option<String>)> {
    judged
        .findings
        .iter()
        .map(|f| {
            (
                f.rules[0],
                f.code,
                f.location.as_ref().and_then(|at| at.pointer.clone()),
            )
        })
        .collect()
}

/// The location agrees with the bytes: its line counts newlines before the
/// offset, its column counts characters since the line began.
fn assert_located(bytes: &[u8], finding: &Diagnostic) {
    let at = finding.location.as_ref().expect("a location");
    let before = &bytes[..at.offset.min(bytes.len())];
    assert_eq!(at.line, before.iter().filter(|b| **b == b'\n').count() + 1);
    let start = before
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let column = std::str::from_utf8(&before[start..])
        .unwrap()
        .chars()
        .count()
        + 1;
    assert_eq!(at.column, column);
}

#[test]
fn the_app_obi_is_conformant_and_resolves_by_key_and_alias() {
    let app = judged(APP_OBI, &DocumentLimits::ob_default());
    assert_eq!(app.conclusion, Conformance::Conformant, "{app:?}");
    let service =
        Service::new(APP_OBI, &[VALIDATE_DOCUMENT], DocumentLimits::ob_default()).unwrap();
    assert_eq!(service.resolve(Some(OPERATION)).unwrap().key, OPERATION);
    assert_eq!(service.resolve(Some("validate")).unwrap().key, OPERATION);
}

#[test]
fn a_valid_document_is_conformant() {
    let valid = defaults("valid.obi.json");
    assert_eq!(valid.conclusion, Conformance::Conformant);
    assert!(valid.findings.is_empty() && valid.observations.is_empty());
    assert_eq!(valid.evidence.len(), 16);
    assert!(
        valid
            .evidence
            .iter()
            .all(|(_, e)| matches!(e, Evidence::Met | Evidence::NotApplicable))
    );
    assert_eq!(render::exit_code(&Validation::Judged(valid)), 0);
}

#[test]
fn malformed_json_violates_obi_01_with_a_location() {
    let bytes = fixture("malformed.json");
    let malformed = judged(&bytes, &DocumentLimits::ob_default());
    assert_eq!(malformed.conclusion, Conformance::NonConformant);
    assert_eq!(malformed.findings.len(), 1, "{malformed:?}");
    let finding = &malformed.findings[0];
    assert_eq!(
        (finding.rules.as_slice(), finding.status),
        (&["OBI-01"][..], Evidence::Violated)
    );
    assert_located(&bytes, finding);
    let duplicate = defaults("duplicate-member.json");
    assert_eq!(duplicate.conclusion, Conformance::NonConformant);
    assert!(
        duplicate
            .findings
            .iter()
            .any(|f| f.rules[0] == "OBI-01" && f.code == "duplicate-member"),
        "{duplicate:?}"
    );
}

#[test]
fn nonconformant_findings_are_located_in_document_order() {
    let bytes = fixture("nonconformant.obi.json");
    let found = judged(&bytes, &DocumentLimits::ob_default());
    assert_eq!(found.conclusion, Conformance::NonConformant);
    let triples = triples(&found);
    for expected in [
        (
            "OBI-02",
            "schema-mismatch",
            "/operations/createTask/summary",
        ),
        (
            "OBI-12",
            "reference-target",
            "/operations/createTask/output/$ref",
        ),
        (
            "OBI-06",
            "unknown-operation",
            "/bindings/createTask.api/operation",
        ),
    ] {
        assert!(
            triples.contains(&(expected.0, expected.1, Some(expected.2.to_owned()))),
            "{expected:?} in {triples:?}"
        );
    }
    let offsets: Vec<_> = found
        .findings
        .iter()
        .map(|f| f.location.as_ref().unwrap().offset)
        .collect();
    assert!(offsets.windows(2).all(|w| w[0] <= w[1]), "{offsets:?}");
    for finding in &found.findings {
        assert_located(&bytes, finding);
        assert!(finding.location.as_ref().unwrap().line > 1);
    }
}

/// ob's one finding for each rule at each place (reference tests/validate.rs
/// `one_finding_for_each_rule_at_each_place`): required runs are one.
#[test]
fn findings_group_as_ob_groups_them() {
    let missing = defaults("missing-fields.json");
    let at_root = Some(String::new());
    assert_eq!(
        triples(&missing),
        [
            ("OBI-02", "schema-mismatch", at_root.clone()),
            ("OBI-03", "missing-version", at_root)
        ]
    );
    assert!(missing.findings.iter().all(|f| {
        let at = f.location.as_ref().unwrap();
        (at.line, at.column) == (1, 1)
    }));
    let parts = defaults("name-grammar.obi.json");
    let places: Vec<_> = parts
        .findings
        .iter()
        .map(|f| {
            let at = f.location.as_ref().unwrap();
            (f.rules[0], at.pointer.clone().unwrap(), at.line, at.column)
        })
        .collect();
    assert_eq!(
        places,
        [
            ("OBI-02", "/operations/".to_owned(), 1, 39),
            ("OBI-04", "/operations/".to_owned(), 1, 39),
            ("OBI-02", "/bindings/b".to_owned(), 1, 62),
        ]
    );
}

/// Grouping keeps every SDK finding of a run: each member a required misses
/// stays as data, natively and in the JSON value.
#[test]
fn grouping_keeps_each_findings_evidence() {
    for (name, at) in [
        ("missing-fields.json", ""),
        ("name-grammar.obi.json", "/bindings/b"),
    ] {
        let found = defaults(name);
        let run = found
            .findings
            .iter()
            .find(|f| {
                f.rules == ["OBI-02"]
                    && f.location.as_ref().and_then(|l| l.pointer.as_deref()) == Some(at)
            })
            .expect("a required run");
        assert_eq!(run.parts.len(), 2, "{name}: {run:?}");
        assert!(
            run.parts
                .iter()
                .all(|part| part.keyword == Some("required")),
            "{name}"
        );
        let value = render::json(&Validation::Judged(found.clone()));
        let entry = value["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["rule"] == "OBI-02" && f["location"]["pointer"] == at)
            .unwrap();
        let mut members: Vec<_> = entry["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| {
                (
                    part["details"]["kind"].clone(),
                    part["details"]["member"].clone(),
                )
            })
            .collect();
        members.sort_by_key(|member| member.1.to_string());
        let expected = if at.is_empty() {
            ["openbindings", "operations"]
        } else {
            ["operation", "source"]
        };
        assert_eq!(
            members,
            expected.map(|member| (serde_json::json!("required"), serde_json::json!(member))),
            "{name}"
        );
    }
    // A finding alone carries no parts in JSON, as in ob's entry.
    let alone = render::json(&native::validate(
        &fixture("malformed.json"),
        &DocumentLimits::ob_default(),
    ));
    assert!(alone["findings"][0].get("parts").is_none());
}

/// Arbitrary bytes reach the operation as they are: invalid UTF-8 is judged
/// under OBI-01 at the offending byte, not refused.
#[test]
fn non_utf8_bytes_are_judged_as_given() {
    let bytes = common::NON_UTF8;
    let at = bytes.iter().position(|b| *b == 0xff).unwrap();
    let found = judged(bytes, &DocumentLimits::ob_default());
    assert_eq!(found.conclusion, Conformance::NonConformant);
    let finding = &found.findings[0];
    assert_eq!(
        (finding.rules.as_slice(), finding.code),
        (&["OBI-01"][..], "utf8"),
        "{found:?}"
    );
    let location = finding.location.as_ref().unwrap();
    assert_eq!(
        (location.offset, location.line, location.column),
        (at, 1, at + 1)
    );
}

/// The OBI states the logical input: one JSON string, the bytes in Base64.
#[test]
fn the_logical_input_is_a_base64_string() {
    let obi: serde_json::Value = serde_json::from_slice(APP_OBI).unwrap();
    let operation = &obi["operations"][OPERATION];
    assert_eq!(
        operation["input"],
        serde_json::json!({ "$ref": "#/schemas/Document" })
    );
    let document = &obi["schemas"]["Document"];
    assert_eq!(
        (&document["type"], &document["contentEncoding"]),
        (&serde_json::json!("string"), &serde_json::json!("base64"))
    );
    assert!(
        operation["description"]
            .as_str()
            .unwrap()
            .contains("canonical standard Base64")
    );
}

/// Every member the JSON value carries is one the output schema declares,
/// and every member it requires is there.
#[test]
fn the_json_value_fits_the_output_schema() {
    let obi: serde_json::Value = serde_json::from_slice(APP_OBI).unwrap();
    let schemas = &obi["schemas"];
    let fits = |value: &serde_json::Value, name: &str| {
        let schema = &schemas[name];
        let object = value
            .as_object()
            .unwrap_or_else(|| panic!("{name}: {value}"));
        for key in object.keys() {
            assert!(
                schema["properties"].get(key).is_some(),
                "{key} undeclared in {name}"
            );
        }
        for key in schema["required"].as_array().unwrap() {
            assert!(
                object.contains_key(key.as_str().unwrap()),
                "{key} missing from {value}"
            );
        }
    };
    let mut inputs: Vec<Vec<u8>> = FIXTURES.iter().map(|name| fixture(name)).collect();
    inputs.push(common::NON_UTF8.to_vec());
    for bytes in inputs {
        let value = render::json(&native::validate(&bytes, &DocumentLimits::ob_default()));
        if value["conclusion"] == "not-checked" {
            fits(&value, "NotChecked");
            continue;
        }
        fits(&value, "Judged");
        let diagnostics = value["findings"]
            .as_array()
            .unwrap()
            .iter()
            .chain(value["observations"].as_array().into_iter().flatten());
        for diagnostic in diagnostics {
            fits(diagnostic, "Finding");
            if let Some(at) = diagnostic.get("location") {
                fits(at, "Location");
            }
            for part in diagnostic["parts"].as_array().into_iter().flatten() {
                fits(part, "Part");
            }
        }
    }
}

#[test]
fn columns_count_characters_not_bytes() {
    let bytes = fixture("unicode-column.obi.json");
    let found = judged(&bytes, &DocumentLimits::ob_default());
    let finding = found
        .findings
        .iter()
        .find(|f| f.location.as_ref().and_then(|at| at.pointer.as_deref()) == Some("/bogus"))
        .expect("a finding at /bogus");
    assert_eq!(finding.rules, ["OBI-02"]);
    assert_located(&bytes, finding);
    let at = finding.location.as_ref().unwrap();
    // Three é of two bytes and one ✓ of three: five bytes more than characters.
    assert_eq!(at.column, at.offset + 1 - 5);
}

#[test]
fn another_line_is_refused_unjudged() {
    let outcome = native::validate(
        &fixture("unsupported.obi.json"),
        &DocumentLimits::ob_default(),
    );
    let Validation::Unsupported {
        declared,
        supported_line,
    } = &outcome
    else {
        panic!("judged: {outcome:?}");
    };
    assert_eq!((declared.as_str(), *supported_line), ("0.3.0", "0.2"));
    assert_eq!(render::exit_code(&outcome), 3);
    assert_eq!(
        render::json(&outcome)["error"]["code"],
        "ERR_UNSUPPORTED_VERSION"
    );
}

/// Low custom limits: each admission limit leaves every rule inconclusive,
/// one finding under all sixteen, at the parser's offset without a pointer.
#[test]
fn each_admission_limit_is_one_undetermined_finding() {
    let document = br#"{"openbindings":"0.2.0","operations":{"a":{}}}"#;
    for (limits, code) in [
        (DocumentLimits::custom(16, 100, 1000), "byte-limit"),
        (DocumentLimits::custom(1024, 2, 1000), "depth-limit"),
        (DocumentLimits::custom(1024, 100, 4), "node-limit"),
    ] {
        let outcome = judged(document, &limits);
        assert_eq!(outcome.conclusion, Conformance::Undetermined, "{code}");
        assert!(
            outcome
                .evidence
                .iter()
                .all(|(_, e)| *e == Evidence::Inconclusive)
        );
        assert_eq!(outcome.findings.len(), 1, "{code}: {outcome:?}");
        let finding = &outcome.findings[0];
        assert_eq!(finding.code, code);
        assert_eq!(finding.rules.len(), 16);
        assert_eq!(finding.location.as_ref().unwrap().pointer, None);
        let text = render::text(&Validation::Judged(outcome.clone()), "x.json").stdout;
        assert!(text.contains(": OBI-01 to OBI-16: "), "{text}");
        assert!(
            text.contains("x.json: conformance undetermined, 1 finding ("),
            "{text}"
        );
        assert_eq!(render::exit_code(&Validation::Judged(outcome)), 4);
    }
    // ob's default depth: ten thousand levels admitted, one more is not.
    let deep = judged(
        &ob_host_trial::differential::deep(),
        &DocumentLimits::ob_default(),
    );
    assert_eq!(deep.findings[0].code, "depth-limit");
    assert_eq!(deep.findings[0].location.as_ref().unwrap().column, 10_049);
}

#[test]
fn the_service_exposes_the_same_implementation_in_process() {
    let limits = DocumentLimits::custom(4096, 64, 4096);
    let service = Service::new(APP_OBI, &[VALIDATE_DOCUMENT], limits).unwrap();
    for name in FIXTURES {
        let bytes = fixture(name);
        assert_eq!(
            service.call(Some("validate"), &bytes).unwrap(),
            native::validate(&bytes, &limits),
            "{name}"
        );
    }
}

#[test]
fn the_service_refuses_what_it_cannot_resolve() {
    let limits = DocumentLimits::ob_default();
    let service = Service::new(APP_OBI, &[VALIDATE_DOCUMENT], limits).unwrap();
    let code = |name: Option<&str>| service.call(name, b"{}").unwrap_err().code;
    assert_eq!(code(None), "ERR_OPERATION_MISSING");
    assert_eq!(code(Some("validateDocuments")), "ERR_OPERATION_NOT_FOUND");
    let empty = Service::new(APP_OBI, &[], limits).unwrap();
    assert_eq!(
        empty.call(Some(OPERATION), b"{}").unwrap_err().code,
        "ERR_OPERATION_UNIMPLEMENTED"
    );
    let refused = |obi: &[u8], implementations: &[Implementation]| {
        Service::new(obi, implementations, limits)
            .err()
            .unwrap()
            .code
    };
    assert_eq!(
        refused(br#"{"openbindings":"0.2.0"}"#, &[VALIDATE_DOCUMENT]),
        "ERR_OBI_INVALID"
    );
    assert_eq!(
        refused(
            br#"{"openbindings":"0.3.0","operations":{}}"#,
            &[VALIDATE_DOCUMENT]
        ),
        "ERR_OBI_INVALID"
    );
    assert_eq!(refused(b"{", &[VALIDATE_DOCUMENT]), "ERR_OBI_INVALID");
    let unknown = Implementation {
        operation: "nope",
        ..VALIDATE_DOCUMENT
    };
    assert_eq!(refused(APP_OBI, &[unknown]), "ERR_IMPLEMENTATION_UNKNOWN");
    let alias = Implementation {
        operation: "validate",
        ..VALIDATE_DOCUMENT
    };
    assert_eq!(
        refused(APP_OBI, &[VALIDATE_DOCUMENT, alias]),
        "ERR_IMPLEMENTATION_DUPLICATE"
    );
}
