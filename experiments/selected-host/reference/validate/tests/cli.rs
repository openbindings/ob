//! Both CLIs, as real subprocesses with ob's default limits and in process
//! with low custom ones: outcomes match the native implementation, and both
//! designs print and exit alike, refusals included.
mod common;
use common::{DESIGNS, Design, FIXTURES, OPERATION, Run, fixture, in_process, subprocess};
use ob_host_trial::{
    native::{self, DocumentLimits, Implementation, VALIDATE_DOCUMENT},
    shared::{APP_OBI, config::Config, render},
};

fn both(args: &[&str], stdin: &[u8]) -> Run {
    let a = subprocess(Design::A, args, stdin);
    let b = subprocess(Design::B, args, stdin);
    assert_eq!(a, b, "{args:?}");
    a
}

#[test]
fn every_fixture_prints_and_exits_as_the_native_outcome_says() {
    for name in FIXTURES {
        let outcome = native::validate(&fixture(name), &DocumentLimits::ob_default());
        let printed = render::text(&outcome, name);
        let run = both(&[OPERATION, name], b"");
        assert_eq!(run.code, i32::from(render::exit_code(&outcome)), "{name}");
        assert_eq!(
            (run.stdout.as_str(), run.stderr.as_str()),
            (printed.stdout.as_str(), printed.stderr.as_str())
        );
    }
    let run = both(&["validate", "valid.obi.json"], b"");
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .starts_with("valid.obi.json: conformant (OpenBindings "),
        "{run:?}"
    );
    let run = both(&[OPERATION, "unsupported.obi.json"], b"");
    assert_eq!((run.code, run.stdout.as_str()), (3, ""));
    assert!(
        run.stderr.ends_with("(ERR_UNSUPPORTED_VERSION)\n"),
        "{run:?}"
    );
}

#[test]
fn standard_input_is_read_under_obs_default_depth() {
    let run = both(&[OPERATION, "-"], &ob_host_trial::differential::deep());
    assert_eq!(run.code, 4, "{run:?}");
    assert!(
        run.stdout
            .starts_with("<stdin>:1:10049: OBI-01 to OBI-16: "),
        "{run:?}"
    );
    assert!(
        run.stdout
            .contains("<stdin>: conformance undetermined, 1 finding (")
    );
    let run = both(&[OPERATION, "-"], b"");
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.stdout.starts_with("<stdin>:1:1: OBI-01: "), "{run:?}");
}

/// Bytes that are not UTF-8 reach the operation raw through standard input.
#[test]
fn non_utf8_input_is_judged_as_the_native_outcome_says() {
    let outcome = native::validate(common::NON_UTF8, &DocumentLimits::ob_default());
    let run = both(&[OPERATION, "-"], common::NON_UTF8);
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(run.stdout, render::text(&outcome, "<stdin>").stdout);
}

#[test]
fn refusals_are_one_error_line_and_exit_2() {
    for (args, expected) in [
        (
            &[] as &[&str],
            "error: no operation was named (ERR_OPERATION_MISSING)\n",
        ),
        (
            &[""],
            "error: no operation was named (ERR_OPERATION_MISSING)\n",
        ),
        (
            &["nope", "valid.obi.json"],
            "error: no operation named \"nope\" in the application OBI (ERR_OPERATION_NOT_FOUND)\n",
        ),
        (
            &[OPERATION],
            "error: expected <operation> <document>, the document a path or - for standard input (ERR_USAGE)\n",
        ),
        (
            &[OPERATION, "a", "b"],
            "error: expected <operation> <document>, the document a path or - for standard input (ERR_USAGE)\n",
        ),
        (
            &[OPERATION, "missing.obi.json"],
            "error: missing.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\n",
        ),
    ] {
        let run = both(args, b"");
        assert_eq!(
            (run.code, run.stdout.as_str(), run.stderr.as_str()),
            (2, "", expected),
            "{args:?}"
        );
    }
    let run = both(&[OPERATION, "."], b"");
    assert_eq!(run.code, 2, "{run:?}");
    assert!(
        run.stderr.ends_with("(ERR_DOCUMENT_UNREADABLE)\n"),
        "{run:?}"
    );
}

/// Setup refusals need another OBI or implementation list, so they run in
/// process, where both designs take them as the binaries do.
#[test]
fn setup_refusals_match_across_designs() {
    let config = Config::ob_default();
    let unknown = Implementation {
        operation: "nope",
        ..VALIDATE_DOCUMENT
    };
    let alias = Implementation {
        operation: "validate",
        ..VALIDATE_DOCUMENT
    };
    let cases: [(&[u8], &[Implementation], &str); 5] = [
        (
            br#"{"openbindings":"0.2.0"}"#,
            &[VALIDATE_DOCUMENT],
            "ERR_OBI_INVALID",
        ),
        (b"not json", &[VALIDATE_DOCUMENT], "ERR_OBI_INVALID"),
        (APP_OBI, &[unknown], "ERR_IMPLEMENTATION_UNKNOWN"),
        (
            APP_OBI,
            &[VALIDATE_DOCUMENT, alias],
            "ERR_IMPLEMENTATION_DUPLICATE",
        ),
        (APP_OBI, &[], "ERR_OPERATION_UNIMPLEMENTED"),
    ];
    for (obi, implementations, code) in cases {
        let runs = DESIGNS.map(|design| {
            in_process(
                design,
                &[OPERATION, "valid.obi.json"],
                b"",
                obi,
                implementations,
                &config,
            )
        });
        assert_eq!(runs[0], runs[1], "{code}");
        assert_eq!(runs[0].code, 2);
        assert!(
            runs[0].stderr.ends_with(&format!("({code})\n")),
            "{:?}",
            runs[0]
        );
    }
}

/// Low custom limits reach the operation through explicit configuration.
#[test]
fn custom_limits_bound_reading_and_admission() {
    for (limits, code) in [
        (DocumentLimits::custom(16, 100, 1000), "byte-limit"),
        (DocumentLimits::custom(4096, 2, 1000), "depth-limit"),
        (DocumentLimits::custom(4096, 100, 8), "node-limit"),
    ] {
        let config = Config::with_limits(limits);
        let runs = DESIGNS.map(|design| {
            in_process(
                design,
                &[OPERATION, "valid.obi.json"],
                b"",
                APP_OBI,
                &[VALIDATE_DOCUMENT],
                &config,
            )
        });
        assert_eq!(runs[0], runs[1], "{code}");
        assert_eq!(runs[0].code, 4, "{code}: {:?}", runs[0]);
        assert!(
            runs[0].stdout.contains(": OBI-01 to OBI-16: "),
            "{code}: {:?}",
            runs[0]
        );
        // The bytes read stop one past the limit, as ob reads.
        let bytes = fixture("valid.obi.json");
        let bound = bytes.len().min(limits.read_bound());
        let expected = native::validate(&bytes[..bound], &limits);
        let name = common::fixtures()
            .join("valid.obi.json")
            .to_string_lossy()
            .into_owned();
        assert_eq!(runs[0].stdout, render::text(&expected, &name).stdout);
    }
}
