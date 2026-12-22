use host13::config::{self, CEILING_INPUT_BYTES, Limits};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn own() -> (u64, u64) {
    config::own_identity().unwrap()
}

fn parse(text: &str) -> Result<Vec<config::Entry>, String> {
    config::parse(text.as_bytes(), own())
}

fn one(fields: &str) -> String {
    format!(
        r#"{{"entries":[{{"name":"check","operation":"lookup","program":"/bin/sh","mode":"pipe"{fields}}}]}}"#
    )
}

fn refused(text: &str, needle: &str) {
    let error = parse(text).expect_err(text);
    assert!(error.contains(needle), "{error:?} lacks {needle:?}");
}

#[test]
fn example_parses_with_defaults() {
    let entries = parse(&one(r#","args":["validate"]"#)).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(
        (entry.name.as_str(), entry.operation.as_str()),
        ("check", "lookup")
    );
    assert!(entry.program.is_absolute());
    assert_eq!(entry.args, ["validate"]);
    assert_eq!(entry.limits, Limits::default());
}

#[test]
fn empty_entries_are_valid() {
    assert!(parse(r#"{"entries":[]}"#).unwrap().is_empty());
}

#[test]
fn limits_are_positive_and_capped() {
    let entries = parse(&one(&format!(
        r#","maxInputBytes":{CEILING_INPUT_BYTES},"maxOutputBytes":1,"timeoutMs":30000"#
    )))
    .unwrap();
    assert_eq!(entries[0].limits.max_output_bytes, 1);
    assert_eq!(entries[0].limits.timeout, Duration::from_millis(30_000));
    for bad in [
        r#","timeoutMs":0"#,
        r#","timeoutMs":30001"#,
        r#","maxOutputBytes":8388609"#,
        r#","maxInputBytes":75497474"#,
        r#","maxInputBytes":1.5"#,
        r#","maxInputBytes":-1"#,
        r#","maxInputBytes":"10""#,
    ] {
        refused(&one(bad), "must be an integer");
    }
}

#[test]
fn duplicate_members_are_refused_anywhere() {
    refused(r#"{"entries":[],"entries":[]}"#, "repeats");
    refused(&one(r#","mode":"pipe""#), "repeats");
}

#[test]
fn unknown_and_missing_fields_are_refused() {
    refused(r#"{"entries":[],"extra":1}"#, "unknown field");
    refused(&one(r#","env":{}"#), "unknown field");
    refused(r#"{}"#, "entries must be an array");
    for missing in ["name", "operation", "program", "mode"] {
        let mut entry = vec![
            ("name", "\"a\""),
            ("operation", "\"lookup\""),
            ("program", "\"/bin/sh\""),
            ("mode", "\"pipe\""),
        ];
        entry.retain(|(field, _)| *field != missing);
        let body: Vec<String> = entry.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
        refused(
            &format!(r#"{{"entries":[{{{}}}]}}"#, body.join(",")),
            missing,
        );
    }
    refused(&one(r#","args":"x""#), "args");
    refused(&one(r#","args":[1]"#), "args");
}

#[test]
fn only_pipe_mode() {
    let text = one("").replace(r#""mode":"pipe""#, r#""mode":"exec""#);
    refused(&text, "unsupported mode");
}

#[test]
fn duplicate_exposure_names_are_refused() {
    let entry = r#"{"name":"a","operation":"lookup","program":"/bin/sh","mode":"pipe"}"#;
    refused(
        &format!(r#"{{"entries":[{entry},{entry}]}}"#),
        "duplicate name",
    );
}

#[test]
fn programs_must_be_absolute_existing_executables() {
    let with = |program: &str| one("").replace("/bin/sh", program);
    refused(&with("sh"), "absolute");
    refused(&with("./sh"), "absolute");
    refused(&with("/nonexistent/provider"), "cannot be resolved");
    refused(&with("/etc/hosts"), "not an executable");
    refused(&with("/bin"), "not an executable");
}

#[test]
fn the_host_itself_is_refused_directly_and_through_a_symlink() {
    let exe = std::env::current_exe().unwrap();
    let with = |program: &PathBuf| one("").replace("/bin/sh", program.to_str().unwrap());
    refused(&with(&exe), "recursive bootstrap");
    // A fresh name: creation fails rather than replace anything, and only
    // the link made here is removed.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let link = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("host13-self-link-{}-{nanos}", std::process::id()));
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    let result = parse(&with(&link));
    std::fs::remove_file(&link).unwrap();
    let error = result.expect_err("symlink to the host");
    assert!(error.contains("recursive bootstrap"), "{error:?}");
}
