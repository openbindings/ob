//! The independent consumer on its own: composition and refusal, and what
//! it links. This crate builds with `ob-validate` and the SDK alone, so that
//! it compiles and runs here at all shows the shared decisions need nothing
//! of ob's terminal, argument parsing or runtime. Its equivalence with the
//! actual `ob validate` is tested in ob's tests/validate_embedding.rs.
use ob_validate_host::{
    FailingExample, Host, Implementation, OBI, Outcome, Refusal, VALIDATE_DOCUMENT, validate,
};
use openbindings::Conformance;
use std::sync::atomic::{AtomicUsize, Ordering};

const TASKS: &str = include_str!("../../../tests/fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("../../../tests/fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("../../../tests/fixtures/validate/draft.obi.json");
const V03: &str = r#"{"openbindings":"0.3.0","operations":{}}"#;

/// ob's validate tests' document nested past the SDK's default depth.
fn too_deep() -> String {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    )
}

/// What a caller reads first of an outcome, to compare two. ob's
/// tests/validate_embedding.rs compares every member.
fn facts(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Unsupported(refusal) => format!("unsupported {}", refusal.declared()),
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => {
            let report = validation.report();
            let external = (external.as_ref()).map(|external| match external {
                Ok(externals) => Ok(externals.schemas.len()),
                Err(refusal) => Err(refusal.code.to_string()),
            });
            format!(
                "{:?} {} {external:?} {failing_examples:?}",
                report.conclusion,
                report.findings.len()
            )
        }
    }
}

static CALLS: AtomicUsize = AtomicUsize::new(0);

fn counted(bytes: &[u8]) -> Outcome {
    CALLS.fetch_add(1, Ordering::SeqCst);
    validate(bytes)
}

const COUNTED: Implementation = Implementation {
    operation: "validateDocument",
    run: counted,
};

/// The selected OBI and the implementation are given explicitly, as trusted
/// code, and checked before any request. Malformed or untrusted setup and
/// every refused request are refused before the implementation runs. The
/// OBI authorizes operation names only: it declares no schema, and the host
/// applies none.
#[test]
fn composition_is_explicit_and_refuses_before_anything_runs() {
    let calls = || CALLS.load(Ordering::SeqCst);
    let deep = too_deep();
    let refused = |obi: &[u8], implementation| Host::compose(obi, implementation).err();
    assert_eq!(
        refused(V03.as_bytes(), COUNTED),
        Some(Refusal::ObiUnsupported {
            declared: "0.3.0".into()
        })
    );
    assert_eq!(
        refused(DRAFT.as_bytes(), COUNTED),
        Some(Refusal::ObiNotConformant(Conformance::NonConformant))
    );
    assert_eq!(
        refused(deep.as_bytes(), COUNTED),
        Some(Refusal::ObiNotConformant(Conformance::Undetermined))
    );
    for malformed in [
        &b"{"[..],
        b"",
        b"\xff\xfe",
        br#"{"openbindings":"0.2.0","operations":{},"operations":{}}"#,
    ] {
        assert!(matches!(
            refused(malformed, COUNTED),
            Some(Refusal::ObiNotConformant(_)) | Some(Refusal::ObiUnsupported { .. })
        ));
    }
    let unauthorized = Implementation {
        operation: "bundleDocument",
        run: counted,
    };
    assert_eq!(
        refused(OBI, unauthorized),
        Some(Refusal::Undeclared("bundleDocument"))
    );
    // Another application's OBI does not declare this operation.
    assert_eq!(
        refused(ACME.as_bytes(), COUNTED),
        Some(Refusal::Undeclared("validateDocument"))
    );
    assert_eq!(calls(), 0);

    // An implementation may state its operation by alias; the host serves
    // the key.
    let by_alias = Implementation {
        operation: "validate",
        run: counted,
    };
    assert_eq!(
        Host::compose(OBI, by_alias).unwrap().key(),
        "validateDocument"
    );
    // The one composition the crate makes is the selected OBI's operation.
    let selected = Host::compose(OBI, VALIDATE_DOCUMENT).unwrap();
    assert_eq!(selected.key(), Host::selected().unwrap().key());
    let host = Host::compose(OBI, COUNTED).unwrap();
    assert_eq!(calls(), 0);
    let bytes = TASKS.as_bytes();
    let refusal = |name: Option<&str>| host.call(name, bytes).err();
    assert_eq!(refusal(None), Some(Refusal::Missing));
    assert_eq!(refusal(Some("")), Some(Refusal::Missing));
    assert_eq!(
        refusal(Some("validat")),
        Some(Refusal::Unknown("validat".into()))
    );
    assert_eq!(
        refusal(Some("formatDocument")),
        Some(Refusal::Unserved("formatDocument".into()))
    );
    assert_eq!(calls(), 0);
    let hosted = host.call(Some("validate"), bytes).unwrap();
    assert_eq!(calls(), 1);
    assert_eq!(facts(&hosted), facts(&validate(bytes)));
    // The selected OBI states no contract the host could apply.
    let obi = ob_validate::document_limits::validate(OBI)
        .unwrap()
        .conformant()
        .unwrap();
    for operation in obi.operations() {
        assert!(
            operation.input().is_none() && operation.output().is_none(),
            "{}",
            operation.key()
        );
    }
}

/// The selected operation, through the host this crate composes, gives the
/// typed answer for a failing example value, as ob validate counts it.
#[test]
fn the_selected_operation_answers_in_process() {
    let failing = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"},"examples":{"e":{"input":123}}}}}"#;
    let hosted = Host::selected()
        .unwrap()
        .call(Some("validateDocument"), failing.as_bytes());
    let Ok(Outcome::Judged {
        validation,
        external: Some(Ok(externals)),
        failing_examples: Some(examples),
    }) = hosted
    else {
        panic!("a conformant document expected");
    };
    assert_eq!(validation.report().conclusion, Conformance::Conformant);
    assert!(externals.schemas.is_empty() && !externals.incomplete);
    let expected = FailingExample {
        operation: "a".into(),
        example: "e".into(),
        side: "input",
    };
    assert_eq!(examples, [expected]);
}

/// Belt and braces beside the build: the code of the shared crate and of
/// this consumer names none of ob's CLI machinery, and neither manifest
/// names a CLI or runtime dependency. `cargo tree -p ob-validate-host`
/// shows the whole graph (README).
#[test]
fn the_consumer_needs_no_parser_terminal_or_host() {
    // Called directly, with no host: composition is the embedder's choice.
    let outcome = validate(ACME.as_bytes());
    assert!(
        facts(&outcome).starts_with("Conformant "),
        "{}",
        facts(&outcome)
    );
    let sources = [
        (
            "validate/src/lib.rs",
            include_str!("../../validate/src/lib.rs"),
        ),
        (
            "validate/src/document_limits.rs",
            include_str!("../../validate/src/document_limits.rs"),
        ),
        (
            "validate/src/embedding.rs",
            include_str!("../../validate/src/embedding.rs"),
        ),
        (
            "validate/src/externals.rs",
            include_str!("../../validate/src/externals.rs"),
        ),
        (
            "validate/src/kind_data.rs",
            include_str!("../../validate/src/kind_data.rs"),
        ),
        (
            "validate/src/verdict.rs",
            include_str!("../../validate/src/verdict.rs"),
        ),
        ("validate-host/src/lib.rs", include_str!("../src/lib.rs")),
    ];
    let words = [
        "clap",
        "ArgMatches",
        "crate::output",
        "crate::obi",
        "crate::text",
        "crate::findings",
        "Warnings",
        "Loaded",
        "stdout",
        "stderr",
        "stdin",
        "print",
        "std::io",
        "std::process",
        "std::env",
        "exit",
        "#[path",
        "Registry",
        "Provider",
        "tokio",
    ];
    for (file, source) in sources {
        for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for word in words {
                assert!(!line.contains(word), "{file} names {word}: {line}");
            }
        }
    }
    let manifests = [
        (
            "validate/Cargo.toml",
            include_str!("../../validate/Cargo.toml"),
        ),
        ("validate-host/Cargo.toml", include_str!("../Cargo.toml")),
    ];
    let dependencies = [
        "clap",
        "tokio",
        "reqwest",
        "hyper",
        "rustix",
        "libc",
        "signal-hook",
        "openbindings-cli",
        "openbindings-openapi",
        "openbindings-invocation",
        "dynamic-openapi-client",
    ];
    for (file, manifest) in manifests {
        for line in manifest
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
        {
            for name in dependencies {
                assert!(!line.contains(name), "{file} names {name}: {line}");
            }
        }
    }
}
