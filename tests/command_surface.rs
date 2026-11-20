use std::process::Command;

fn ob() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command.env("NO_COLOR", "1");
    command
}

#[test]
fn help_and_version_work_without_a_document() {
    // Command help carries a usage line; a help topic is prose and does not.
    for (args, usage) in [
        (vec![], true),
        (vec!["--help"], true),
        (vec!["help"], true),
        (vec!["operation"], true),
        (vec!["help", "source", "pull"], true),
        (vec!["source", "pull", "--help"], true),
        (vec!["invoke", "-h"], true),
        (vec!["source", "add", "-h"], true),
        (vec!["help", "documents"], false),
        (vec!["help", "exit-codes"], false),
        (vec!["help", "output"], false),
    ] {
        let output = ob().args(&args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert_eq!(help.contains("Usage:"), usage, "{args:?}: {help}");
    }
    // -h is the summary cut; --help is the whole page.
    let short =
        String::from_utf8(ob().args(["source", "pull", "-h"]).output().unwrap().stdout).unwrap();
    let long = String::from_utf8(
        ob().args(["source", "pull", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(short.len() < long.len());
    assert!(short.contains("Exit status:") && long.contains("Exit status:"));
    assert!(long.contains("Changes are proposals") && !short.contains("Changes are proposals"));
    let output = ob().arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains(env!("CARGO_PKG_VERSION"))
    );
    let output = ob().args(["help", "primer"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn removed_commands_get_a_fixed_hint() {
    for (args, hint) in [
        (
            vec!["synthesize", "openapi.json"],
            "ob source add adds a source",
        ),
        (vec!["source", "status", "x"], "ob source pull --check"),
        (
            vec!["kind", "check", "example.openapi@1"],
            "ob kind list --supports",
        ),
        (vec!["version"], "ob --version prints the version"),
    ] {
        let output = ob().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("error: ob has no "), "{error}");
        assert!(error.contains(hint), "{error}");
    }
}

#[test]
fn completion_scripts_are_real_and_do_not_offer_fixture_names() {
    for (shell, marker) in [
        ("bash", "complete"),
        ("zsh", "#compdef ob"),
        ("fish", "complete -c ob"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        let output = ob().args(["completion", shell]).output().unwrap();
        assert!(output.status.success(), "{shell}: {output:?}");
        assert!(output.stderr.is_empty());
        let script = String::from_utf8(output.stdout).unwrap();
        for token in [marker, "source", "invoke", "interface-version"] {
            assert!(script.contains(token), "{shell}: missing {token}");
        }
        assert!(
            !script.contains("createTask.http"),
            "sample names must not be real completions"
        );
    }
}

#[test]
fn argument_errors_are_distinct_and_do_not_echo_supplied_secrets() {
    for args in [
        vec!["show"],
        vec!["show", "x", "-F", "yaml"],
        vec!["binding", "add", "x", "b"],
        vec!["validate", "-", "--operation", "op", "--input", "-"],
        vec![
            "context",
            "set",
            "x",
            "s",
            "{\"token\":\"do-not-echo-this\"}",
        ],
        vec![
            "invoke",
            "x",
            "op",
            "--context",
            "{\"token\":\"do-not-echo-this\"}",
        ],
    ] {
        let output = ob().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("error: "), "{error}");
        assert!(!error.contains("do-not-echo-this"), "{error}");
    }
}

#[test]
fn a_literal_dash_outside_an_input_source_does_not_consume_stdin() {
    let args = [
        "source",
        "add",
        "-",
        "k",
        "--kind",
        "example@1",
        "--description",
        "-",
    ];
    let result = ob().args(args).output().unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("expected a JSON value"));
}
