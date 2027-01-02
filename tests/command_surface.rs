use std::process::Command;

fn ob() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .env(
            "OB_CONFIG_DIR",
            std::env::temp_dir().join(format!("ob-test-config-{}", std::process::id())),
        )
        .env("NO_COLOR", "1");
    command
}

#[test]
fn invoke_accepts_the_report_format_in_each_spelling_even_on_usage_failure() {
    for format in [vec!["-F", "json"], vec!["-Fjson"], vec!["--format=json"]] {
        let output = ob()
            .arg("invoke")
            .args(format)
            .arg("--unknown-flag")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let err = String::from_utf8(output.stderr).unwrap();
        let report: serde_json::Value = serde_json::from_str(err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_USAGE");
        assert_eq!(report["mayHaveTakenEffect"], false);
        assert!(report.get("diagnostic").is_none());
    }
}

#[test]
fn help_and_version_work_without_a_document() {
    // Command help carries a usage line; a help topic is prose and does not.
    for (args, usage) in [
        (vec![], true),
        (vec!["--help"], true),
        (vec!["help"], true),
        (vec!["help", "source"], true),
        (vec!["help", "source", "pull"], true),
        (vec!["source", "pull", "--help"], true),
        (vec!["invoke", "-h"], true),
        (vec!["source", "add", "-h"], true),
        (vec!["help", "documents"], false),
        (vec!["help", "exit-codes"], false),
        (vec!["help", "output"], false),
        (vec!["help", "interfaces"], false),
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
    assert!(long.contains("and what they need"));
    // The summary says what the arguments are, and points to the exit
    // statuses the page lists (choice 76).
    assert!(short.contains("\nArguments:\n  <obi> "));
    assert!(!short.contains("Exit status:") && long.contains("Exit status:"));
    assert!(short.ends_with("\n\n  See 'ob help exit-codes'.\n"));
    assert!(long.contains("See 'ob help pulling-sources'") && !short.contains("pulling-sources"));
    // The version line names the specification release and revision this
    // ob applies, which CI records (choice 3).
    let output = ob().arg("--version").output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "ob {} (OpenBindings {}, revision {})\n",
            env!("CARGO_PKG_VERSION"),
            openbindings::APPLIED_SPEC_RELEASE,
            &openbindings::APPLIED_SPEC_REVISION[..7]
        )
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
            vec!["kind", "check", "local.openapi-3.1.r3"],
            "ob kind lists what this ob supports",
        ),
        (
            vec!["diff", "a.obi.json", "b.obi.json"],
            "git diff shows what changed; ob compat shows whether it matters to callers",
        ),
        (
            vec!["version"],
            "ob --version prints ob's version and the OpenBindings release it applies",
        ),
        // The part groups and patch went with choice 62; the part views are
        // ob show's, and schema bundle is ob bundle (choices 63, 64).
        (
            vec!["operation", "list", "tasks.obi.json"],
            "ob show <obi> shows the document; ob show <obi> <part> shows one part",
        ),
        (
            vec!["schema", "show", "tasks.obi.json", "Task"],
            "ob show <obi> shows the document; ob show <obi> <part> shows one part",
        ),
        (
            vec!["operation", "add", "tasks.obi.json", "x"],
            "edit the document in your editor, then run ob validate; ob help obi shows how",
        ),
        (
            vec!["binding", "add", "tasks.obi.json", "b"],
            "edit the document in your editor, then run ob validate; ob help obi shows how",
        ),
        (
            vec!["schema", "bundle", "tasks.obi.json"],
            "ob bundle embeds the external schemas a document references",
        ),
        (
            vec!["patch", "tasks.obi.json", "[]"],
            "edit the document, or change it with jq, then run ob fmt and ob validate",
        ),
        (
            vec!["set", "tasks.obi.json"],
            "edit the document in your editor, then run ob validate; ob help obi shows how",
        ),
    ] {
        let output = ob().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.starts_with("error: ob has no "), "{error}");
        assert!(error.contains(hint), "{error}");
    }
}

/// Panel g16 item 8: a verb carried from another CLI gets the command its
/// group has for it, as ob context rm does, and only where it has one.
#[test]
fn group_verbs_from_other_clis_name_the_command_they_mean() {
    let remove = "ob provider remove <id> removes a registration";
    for (args, hint) in [
        (vec!["provider", "rm", "d_0001"], remove),
        (vec!["provider", "delete", "d_0001"], remove),
        (
            vec!["provider", "ls"],
            "ob provider list shows the registrations",
        ),
        (
            vec!["provider", "get", "d_0001"],
            "ob provider list -F json shows a registration; remove it and add it again to change it",
        ),
        (
            vec!["context", "delete", "tasks.obi.json", "httpApi"],
            "ob context remove <obi> <source> removes what is stored for a source",
        ),
        (
            vec!["context", "ls"],
            "ob context list shows what is stored, masked",
        ),
    ] {
        let output = ob().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!(
                "error: ob has no {} {} command\nhint: {hint}\n",
                args[0], args[1]
            )
        );
    }
}

#[test]
fn describe_has_help_and_refuses_unknown_options_and_unreadable_files() {
    let help = ob().args(["describe", "--help"]).output().unwrap();
    assert!(help.status.success() && help.stderr.is_empty());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("Usage: ob describe [<obi>]")
    );
    for (arg, message) in [
        (
            "--unknown",
            "error: ob describe takes no --unknown option\nhint: ob describe --help shows the syntax\n",
        ),
        (
            ".",
            "error: cannot read .: it is a directory (ERR_DOCUMENT_UNREADABLE)\nhint: give the path of a document inside the directory\n",
        ),
    ] {
        let output = ob().args(["describe", arg]).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(String::from_utf8(output.stderr).unwrap(), message);
    }
}

/// The sources, service and installation commands the command audit
/// removed (choice 62), each with its fixed hint from the draft's table
/// (README section 3), exit 2.
#[test]
fn removed_service_commands_get_the_drafted_hint() {
    let show = "ob show <obi> shows the document; ob show <obi> <part> shows one part";
    let edit = "edit the document in your editor, then run ob validate; ob help obi shows how";
    for (args, hint) in [
        (vec!["source", "list", "tasks.obi.json"], show),
        (vec!["source", "show", "tasks.obi.json", "httpApi"], show),
        (vec!["source", "rename", "tasks.obi.json", "a", "b"], edit),
        (vec!["source", "remove", "tasks.obi.json", "a"], edit),
        (
            vec!["context", "show", "tasks.obi.json", "httpApi"],
            "ob context list <obi> <source> shows one record, masked",
        ),
        (
            vec!["kind", "list"],
            "ob kind lists the kinds; ob kind <kind> describes one",
        ),
        (
            vec!["kind", "describe", "local.openapi-3.1.r3"],
            "ob kind lists the kinds; ob kind <kind> describes one",
        ),
        (
            vec!["kind", "check", "local.openapi-3.1.r3"],
            "ob kind lists what this ob supports; ob kind <kind> describes a kind",
        ),
        (
            vec!["provider", "jobs"],
            "ob provider --help states each job's rule; ob kind <kind> shows which provider ob would use",
        ),
        (
            vec!["provider", "resolve", "--job", "pull"],
            "ob provider --help states each job's rule; ob kind <kind> shows which provider ob would use",
        ),
        (
            vec!["provider", "set", "d_0001"],
            "ob provider list -F json shows a registration; remove it and add it again to change it",
        ),
        (
            vec!["provider", "show", "d_0001"],
            "ob provider list -F json shows a registration; remove it and add it again to change it",
        ),
        (
            vec!["provider", "roles"],
            "ob provider --help states the jobs and their rule",
        ),
        // What 0.1 called these jobs, each row ahead of its group's.
        (
            vec!["operation", "exec", "tasks.obi.json", "listTasks"],
            "ob invoke <obi> <operation> calls an operation",
        ),
        (
            vec!["op", "exec", "tasks.obi.json", "listTasks"],
            "ob invoke <obi> <operation> calls an operation",
        ),
        (
            vec!["create", "openapi.json", "-o", "tasks.obi.json"],
            "ob init <obi> starts a document; ob source add <obi> <key> --from <description> --pull fills it from an OpenAPI description",
        ),
        (
            vec!["sync", "tasks.obi.json"],
            "ob source add <obi> <key> --from <description> --replace && ob source pull <obi> <key> --apply && ob source pull <obi> --check updates source <key>, one that ob show <obi> lists, from a newer description, and exits 1 if something is left for you to settle, or 4 if ob cannot tell",
        ),
        (
            vec!["info"],
            "ob --version prints ob's version and the OpenBindings release it applies",
        ),
        (
            vec!["format"],
            "ob fmt <obi> formats a document; ob kind lists the kinds this ob supports",
        ),
        (vec!["formats"], "ob kind lists the kinds this ob supports"),
        // Section 3's rows of choice 79, each before a spelling guess.
        (
            vec!["context", "rm", "tasks.obi.json", "httpApi"],
            "ob context remove <obi> <source> removes what is stored for a source",
        ),
        (
            vec!["context", "update", "tasks.obi.json", "httpApi", "-"],
            "ob context set <obi> <source> <value> replaces what is stored for a source",
        ),
        (
            vec!["provider", "update", "d_0001"],
            "ob provider list -F json shows a registration; remove it and add it again to change it",
        ),
        (
            vec!["fetch", "https://api.example.com"],
            "ob get <url> <file> saves a copy; every command reads a URL",
        ),
        (
            vec!["source", "inspect", "tasks.obi.json"],
            "ob source pull --dry-run shows what a pull would add; ob kind <kind> shows what a kind reads",
        ),
        // Verbs ob never had (choice 74), each row ahead of a spelling
        // guess: delete is never answered with delegate, get with set.
        (
            vec!["context", "get", "tasks.obi.json", "httpApi"],
            "ob context list <obi> <source> shows one record, masked",
        ),
        (vec!["add", "tasks.obi.json", "op"], edit),
        (vec!["delete", "tasks.obi.json", "op"], edit),
        (vec!["remove", "tasks.obi.json", "op"], edit),
        (vec!["rm", "tasks.obi.json", "op"], edit),
        (vec!["rename", "tasks.obi.json", "a", "b"], edit),
        (
            vec!["lint", "tasks.obi.json"],
            "ob validate <obi> checks a document",
        ),
        (
            vec!["check", "tasks.obi.json"],
            "ob validate <obi> checks a document",
        ),
        (
            vec!["shortcut", "list"],
            "ob list shows your shortcuts, and the interfaces in this folder",
        ),
        (
            vec!["shortcut", "rm"],
            "ob shortcut remove <word> removes a shortcut",
        ),
        (
            vec!["call", "tasks.obi.json", "createTask"],
            "ob invoke <obi> <operation> calls an operation",
        ),
        // Round nine (D4): a pull typed without its group, and a help topic
        // typed as a command, whose hint names the topic typed.
        (
            vec!["pull", "tasks.obi.json"],
            "ob source pull <obi> pulls what its sources offer into the document",
        ),
        (vec!["obi"], "ob help obi prints that help topic"),
        (
            vec!["documents"],
            "ob help documents prints that help topic",
        ),
        (
            vec!["exit-codes"],
            "ob help exit-codes prints that help topic",
        ),
        (
            vec!["output", "--help"],
            "ob help output prints that help topic",
        ),
        (
            vec!["interfaces"],
            "ob help interfaces prints that help topic",
        ),
    ] {
        let output = ob().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        // The command's own words: up to the first that is an argument.
        let path = args
            .iter()
            .take_while(|word| !word.contains(['.', '_', ':']) && !word.starts_with('-'))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("error: ob has no {path} command\nhint: {hint}\n"),
            "{args:?}"
        );
    }
}

/// `--` ends ob help's options, as everywhere: the names after it are a
/// topic or a command, printed as without it. A word after it that starts
/// with - is a name, which nothing has.
#[test]
fn help_takes_double_dash_as_the_end_of_options() {
    let page = |args: &[&str]| {
        let output = ob().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty());
        String::from_utf8(output.stdout).unwrap()
    };
    for (with, without) in [
        (vec!["help", "--", "documents"], vec!["help", "documents"]),
        (
            vec!["help", "--", "source", "pull"],
            vec!["help", "source", "pull"],
        ),
        (vec!["help", "--"], vec!["help"]),
    ] {
        assert_eq!(page(&with), page(&without), "{with:?}");
    }
    let (code, stdout, stderr) = stderr_of(&["help", "--", "-h"]);
    assert_eq!((code, stdout.as_str()), (Some(2), ""));
    assert_eq!(
        stderr,
        "error: ob help has no topic or command named \"-h\"\nhint: ob help lists them\n"
    );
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
        for token in [marker, "source", "invoke", "examples"] {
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
        vec!["bundle"],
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
    let args = ["source", "add", "-", "k", "--kind", "-"];
    let result = ob().args(args).output().unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("expected a JSON value"));
}

fn stderr_of(args: &[&str]) -> (Option<i32>, String, String) {
    let output = ob().args(args).output().unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// A document argument that cannot name a file says what it is: empty, or
/// a URL of a scheme ob does not read, its credentials left out.
#[test]
fn an_empty_or_non_http_document_argument_says_so() {
    for (argument, expected) in [
        (
            "",
            "error: the document argument is empty, so it names no document (ERR_DOCUMENT_UNREADABLE)\n",
        ),
        (
            "ftp://user:DO_NOT_ECHO@example.test/x.json",
            "error: cannot read ftp://example.test/x.json: ob reads http and https URLs, not ftp ones (ERR_DOCUMENT_UNREADABLE)\n",
        ),
    ] {
        for command in ["validate", "show"] {
            let (code, stdout, stderr) = stderr_of(&[command, argument]);
            assert_eq!(
                (code, stdout.as_str()),
                (Some(2), ""),
                "{command} {argument:?}"
            );
            assert_eq!(stderr, expected, "{command} {argument:?}");
        }
    }
}

/// Short switches grouped with -h are those switches: -hq and -qh print
/// the summary -h prints.
#[test]
fn grouped_short_switches_with_h_print_the_summary() {
    let summary = ob().args(["validate", "-h"]).output().unwrap();
    for grouped in ["-hq", "-qh"] {
        let output = ob().args(["validate", grouped]).output().unwrap();
        assert!(output.status.success(), "{grouped}: {output:?}");
        assert_eq!(output.stdout, summary.stdout, "{grouped}");
    }
}

/// Usage errors are ob's own error: and hint: lines, never the parser's
/// layout (STYLE S4; INVENTORY S4-1 to S4-4, S15-3).
#[test]
fn usage_errors_are_obs_own_lines() {
    for (args, expected) in [
        (
            vec!["show", "tasks.obi.json", "-q"],
            "error: ob show takes no -q option\nhint: ob show --help shows the syntax\n",
        ),
        (
            vec!["show", "tasks.obi.json", "-F", "yaml"],
            "error: -F takes text or json, not \"yaml\"\nhint: ob show --help shows the syntax\n",
        ),
        (
            vec!["nope"],
            "error: ob has no nope command\nhint: ob --help lists the commands\n",
        ),
        (
            vec!["bundel", "x"],
            "error: ob has no bundel command\nhint: did you mean bundle?\n",
        ),
        (
            vec!["source", "pul"],
            "error: ob has no source pul command\nhint: did you mean source pull?\n",
        ),
        (
            vec!["shwo", "x"],
            "error: ob has no shwo command\nhint: did you mean show?\n",
        ),
        // The start of exactly one name is close to it (e2e2-newcomer);
        // the start of several names suggests none of them.
        (
            vec!["source", "ad", "tasks.obi.json", "newOp"],
            "error: ob has no source ad command\nhint: did you mean source add?\n",
        ),
        (
            vec!["provider", "ad", "x.obi.json"],
            "error: ob has no provider ad command\nhint: did you mean provider add?\n",
        ),
        // A near spelling of a command still gets its guess; only the
        // table's own words get a fixed hint.
        (
            vec!["provide"],
            "error: ob has no provide command\nhint: did you mean provider?\n",
        ),
        (
            vec!["context", "gt", "tasks.obi.json"],
            "error: ob has no context gt command\nhint: ob context --help lists the commands\n",
        ),
        (
            vec!["co"],
            "error: ob has no co command\nhint: ob --help lists the commands\n",
        ),
        // A group with no command is a command left unfinished.
        (
            vec!["source"],
            "error: ob source needs a command: add or pull\nhint: ob source --help shows the syntax\n",
        ),
        (
            vec!["delegate", "list"],
            "error: ob has no delegate command\nhint: use ob provider add, list or remove for local registrations\n",
        ),
        (
            vec!["provider"],
            "error: ob provider needs a command: add, list or remove\nhint: ob provider --help shows the syntax\n",
        ),
        (
            vec!["validate", "tasks.obi.json", "--exam"],
            "error: ob validate takes no --exam option\nhint: did you mean --examples?\n",
        ),
        // ob's options follow the command, so one typed before it is not
        // called unknown.
        (
            vec!["--no-input", "invoke", "tasks.obi.json", "read"],
            "error: --no-input is given before the command that takes it\nhint: options follow the command: ob invoke --no-input ...\n",
        ),
        (
            vec!["-F", "json", "show", "tasks.obi.json"],
            "error: -F is given before the command that takes it\nhint: options follow the command: ob show -F ...\n",
        ),
        (
            vec![
                "--no-input",
                "--timeout",
                "5s",
                "invoke",
                "tasks.obi.json",
                "listTasks",
            ],
            "error: --no-input is given before the command that takes it\nhint: options follow the command: ob invoke --no-input ...\n",
        ),
        (
            vec!["source", "--check", "pull", "tasks.obi.json"],
            "error: --check is given before the command that takes it\nhint: options follow the command: ob source pull --check ...\n",
        ),
        (
            vec!["help", "source", "ad"],
            "error: ob help has no topic or command named \"source ad\"\nhint: did you mean help source add?\n",
        ),
        (
            vec!["help", "outptu"],
            "error: ob help has no topic or command named \"outptu\"\nhint: did you mean help output?\n",
        ),
        (
            vec!["completion", "tcsh"],
            "error: <shell> takes bash, zsh, fish or powershell, not \"tcsh\"\nhint: ob completion --help shows the syntax\n",
        ),
        (
            vec!["help", "nope"],
            "error: ob help has no topic or command named \"nope\"\nhint: ob help lists them\n",
        ),
        // The command table's rows are for commands: ob help takes the name
        // of a page, and pull is the name of none.
        (
            vec!["help", "pull"],
            "error: ob help has no topic or command named \"pull\"\nhint: did you mean help pulling-sources?\n",
        ),
        (
            vec!["operation", "example", "list"],
            "error: ob has no operation example list command\nhint: ob show <obi> shows the document; ob show <obi> <part> shows one part\n",
        ),
        (
            vec!["fmt", "--canonical", "-F", "json", "tasks.obi.json"],
            "error: --canonical cannot be used with -F json: it prints the RFC 8785 bytes, not a report\nhint: ob fmt --help shows the syntax\n",
        ),
        (
            vec!["invoke", "tasks.obi.json", "listTasks", "--timeout", "0s"],
            "error: --timeout takes a positive duration, such as 30s\nhint: ob invoke --help shows the syntax\n",
        ),
        (
            vec!["invoke", "tasks.obi.json", "listTasks", "--timeout", "soon"],
            "error: --timeout takes a duration, such as 30s, 500ms or 1m30s\nhint: ob invoke --help shows the syntax\n",
        ),
        (
            vec!["validate", "-", "--operation", "createTask", "--input", "-"],
            "error: only one argument can read standard input (-)\nhint: ob validate --help shows the syntax\n",
        ),
        (
            vec!["validate", "tasks.obi.json", "--input"],
            "error: --input needs a value\nhint: ob validate --help shows the syntax\n",
        ),
        // An empty entry, as --apply="$EMPTY" gives, names nothing: it is
        // refused, never read as --apply alone, which applies more.
        (
            vec!["source", "pull", "tasks.obi.json", "--apply="],
            "error: --apply= is empty, so it names no entry\nhint: give one after =, as --apply=<entry>, or --apply alone, with no =\n",
        ),
        (
            vec!["show", "a", "b", "c"],
            "error: ob show takes no further argument \"c\"\nhint: ob show --help shows the syntax\n",
        ),
        (
            vec!["show", "x", "-F", "json", "-F", "text"],
            "error: -F can be given only once\nhint: ob show --help shows the syntax\n",
        ),
        (
            vec!["bundle", "x", "--dryrun"],
            "error: ob bundle takes no --dryrun option\nhint: did you mean --dry-run?\n",
        ),
        (
            vec!["show", "--json", "x"],
            "error: ob show takes no --json option\nhint: did you mean -F json?\n",
        ),
        (
            vec!["init", "x", "--name", "-x"],
            "error: --name needs a value\nhint: write a value that starts with - as --name=<value>\n",
        ),
        // e2e7 ci F3, C4: after -- every word is an argument, so a word
        // that looks like an option is one too many, never an option, and
        // no option is suggested for it.
        (
            vec!["init", "--", "-h.obi.json", "--name", "Dash"],
            "error: ob init takes no further argument \"--name\"\nhint: ob init --help shows the syntax\n",
        ),
        (
            vec!["compat", "--", "a.obi.json", "b.obi.json", "--quiet"],
            "error: ob compat takes no further argument \"--quiet\"\nhint: ob compat --help shows the syntax\n",
        ),
        (
            vec!["provider", "remove", "--", "d_9", "--force"],
            "error: ob provider remove takes no further argument \"--force\"\nhint: ob provider remove --help shows the syntax\n",
        ),
        (
            vec!["show", "--", "a", "--formt", "json"],
            "error: ob show takes no further argument \"json\"\nhint: ob show --help shows the syntax\n",
        ),
        (
            vec!["init", "x", "--force", "--", "--force"],
            "error: ob init takes no further argument \"--force\"\nhint: ob init --help shows the syntax\n",
        ),
        (
            vec!["show", "x", "-F", "json", "--", "y", "-F"],
            "error: ob show takes no further argument \"-F\"\nhint: ob show --help shows the syntax\n",
        ),
        // An option the command does not take, typed before the --, is
        // still the one refused.
        (
            vec!["init", "--nam", "--", "x", "--nam"],
            "error: ob init takes no --nam option\nhint: did you mean --name?\n",
        ),
        (
            vec!["init", "--nam=a", "--", "x", "--nam"],
            "error: ob init takes no --nam option\nhint: did you mean --name?\n",
        ),
        (
            vec!["show", "x", "y", "json"],
            "error: ob show takes no further argument \"json\"\nhint: did you mean -F json?\n",
        ),
        (
            vec!["context", "set", "x", "s", "-", "-F", "json"],
            "error: ob context set takes no -F option\nhint: ob context set --help shows the syntax\n",
        ),
        // A check's answer is its exit status only with --check.
        (
            vec!["source", "pull", "x", "-q"],
            "error: ob source pull takes -q only with --check\nhint: ob source pull --help shows the syntax\n",
        ),
        // A value placed after ob invoke's operation is never repeated,
        // since it may be a secret; the line says how one is given.
        (
            vec!["invoke", "x", "createTask", r#"{"secret":"s3cret"}"#],
            "error: ob invoke takes no further argument; a value to send is given with --input\nhint: ob invoke --help shows the syntax\n",
        ),
        (
            vec!["invoke", "x", "createTask", "--yes", "--", "-s3cret"],
            "error: ob invoke takes no further argument; a value to send is given with --input\nhint: ob invoke --help shows the syntax\n",
        ),
    ] {
        let (code, stdout, stderr) = stderr_of(&args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}");
        assert_eq!(stderr, expected, "{args:?}");
    }
}

/// A file named like an option is never taken as one: -h.obi.json is not
/// -h (e2e-ci friction 1), and the error says how to name such a file.
#[test]
fn a_file_named_like_an_option_is_an_error_never_help() {
    for args in [
        vec!["fmt", "--check", "-h.obi.json"],
        vec!["validate", "-q", "-h.obi.json"],
        vec!["validate", "-h.obi.json"],
    ] {
        let (code, stdout, stderr) = stderr_of(&args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
        let command = args[0];
        assert_eq!(
            stderr,
            format!(
                "error: ob {command} takes no -h.obi.json option\nhint: to name the file -h.obi.json, write ./-h.obi.json or put -- before it\n"
            ),
            "{args:?}"
        );
    }
    // -h itself is still the summary, and a negative number is a value.
    let (code, stdout, _) = stderr_of(&["validate", "x", "-h"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("Print help (see more with '--help')"));
    let (code, _, stderr) = stderr_of(&[
        "validate",
        "absent.json",
        "--operation",
        "o",
        "--input",
        "-7",
    ]);
    assert_eq!(code, Some(2));
    assert!(!stderr.contains("option"), "{stderr}");
}

/// A flag takes no value (section 3, choice 79): a value after `=` is a
/// usage error, never read as a switch, so `--dry-run=false` writes nothing
/// and `--check=True` suggests no file named true; `--apply` keeps its
/// optional value.
#[test]
fn a_flag_given_a_value_is_a_usage_error() {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
    let path = dir.path();
    let packed = r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#;
    std::fs::write(path.join("x.json"), packed).unwrap();
    for (args, flag, command) in [
        (
            &["fmt", "x.json", "--dry-run=false"][..],
            "--dry-run",
            "ob fmt",
        ),
        (&["fmt", "x.json", "--check=True"], "--check", "ob fmt"),
        (
            &["fmt", "x.json", "--check", "--quiet=true"],
            "--quiet",
            "ob fmt",
        ),
        (&["fmt", "x.json", "--check", "-q=1"], "-q", "ob fmt"),
        (
            &["validate", "x.json", "--kinds="],
            "--kinds",
            "ob validate",
        ),
        (&["init", "y.json", "--force=false"], "--force", "ob init"),
        (
            &["source", "pull", "x.json", "--check=ordersApi"],
            "--check",
            "ob source pull",
        ),
        (
            &["invoke", "x.json", "a", "--yes=1", "--preflight"],
            "--yes",
            "ob invoke",
        ),
    ] {
        let (code, stdout, stderr) = run_in(path, args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert_eq!(stdout, "", "{args:?}");
        assert_eq!(
            stderr,
            format!("error: {flag} takes no value\nhint: {command} --help shows the syntax\n"),
            "{args:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(path.join("x.json")).unwrap(),
        packed
    );
    assert!(!path.join("y.json").exists());
    let (code, _, stderr) = run_in(path, &["fmt", "x.json", "--dry-run"]);
    assert_eq!(code, Some(0), "{stderr}");
}

/// Runs ob in `dir` and returns its status, standard output and error.
fn run_in(dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = ob()
        .args(args)
        .current_dir(dir)
        .env("OB_CONFIG_DIR", dir.join("config"))
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// Panel g16 item 4: ob fmt given several documents formats each one it
/// can, so its status 3 can follow a file it wrote, and the topic every
/// page points to says so where it says that nothing was written.
#[test]
fn the_exit_codes_topic_says_what_several_documents_leave_written() {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
    let path = dir.path();
    std::fs::write(
        path.join("dirty.obi.json"),
        r#"{"operations":{},"openbindings":"0.2.0"}"#,
    )
    .unwrap();
    std::fs::write(
        path.join("future.obi.json"),
        r#"{"openbindings":"1.0.0","operations":{}}"#,
    )
    .unwrap();
    let (status, _, _) = run_in(path, &["fmt", "dirty.obi.json", "future.obi.json"]);
    assert_eq!(status, Some(3));
    assert!(
        std::fs::read_to_string(path.join("dirty.obi.json"))
            .unwrap()
            .starts_with("{\n  \"openbindings\": \"0.2.0\",")
    );
    let (_, topic, _) = run_in(path, &["help", "exit-codes"]);
    let prose = topic.split_whitespace().collect::<Vec<_>>().join(" ");
    for said in [
        "3 refused: ob understood the request and declined it. A refused edit leaves that \
         document as it was.",
        "Given several documents, ob validate and ob fmt take each on its own, and the most \
         serious status wins: 2, then 3, then 1, then 4, then 0.",
        "so it can exit 2 or 3 having written files;",
    ] {
        assert!(prose.contains(said), "{said}\n{topic}");
    }
}

#[test]
fn the_exit_codes_topic_says_a_bare_pull_can_write_before_exiting_four() {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
    let path = dir.path();
    let document = serde_json::json!({
        "openbindings":"0.2.0", "operations":{}, "sources":{
            "api":{"kind":"local.openapi-3.1.r4","data":{"document":{
                "openapi":"3.1.0", "info":{"title":"Fixture","version":"1"},
                "paths":{"/hello":{"get":{"operationId":"hello","responses":{
                    "200":{"description":"OK","content":{"application/json":{
                        "schema":{"type":"string"}
                    }}}
                }}}}
            }}},
            "other":{"kind":"unsupported@1"}
        }
    });
    let file = path.join("mixed.obi.json");
    std::fs::write(&file, document.to_string()).unwrap();
    let (status, _, stderr) = run_in(path, &["source", "pull", "mixed.obi.json"]);
    assert_eq!(status, Some(4), "{stderr}");
    assert!(stderr.contains("added 1 operation and 1 binding; 1 source skipped"));
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert!(written["operations"].get("hello").is_some());
    let (status, topic, _) = run_in(path, &["help", "exit-codes"]);
    assert_eq!(status, Some(0));
    let prose = topic.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        prose.contains("4 no verdict: a check could not decide, or a pull skipped a source, stopped comparing or left callback uses for review. A pull may have saved other changes. Inspect the file before retrying."),
        "{topic}"
    );
}

/// The output, exit-codes and documents topics say what ob does
/// (e2e2-ci, e2e2-provider, e2e2-newcomer): a failing run prints no
/// result except validate's entries; positions and the root are counted
/// as text and JSON count them; ob diff exits 0 when documents differ
/// without --exit-code; a document over the limits cannot be read by a
/// command that does not judge conformance.
#[test]
fn the_topics_say_what_failing_differing_and_oversized_runs_do() {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
    let path = dir.path();
    let write = |name: &str, text: &str| std::fs::write(path.join(name), text).unwrap();
    write(
        "a.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#,
    );
    write(
        "b.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"}}}}"#,
    );
    let zeros = vec!["0"; 3_000_001].join(",");
    write(
        "big.obi.json",
        &format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x-big":[{zeros}]}}"#),
    );

    let (_, output, _) = run_in(path, &["help", "output"]);
    assert!(!output.contains("result, and with -F json standard output is exactly one JSON value"));
    for said in [
        "A command that stops prints an error: line or a JSON failure report on\nstandard error.",
        "with -F json one for each document it\ncould not check, carrying the error",
        "Otherwise, with -F json, standard output is exactly one\nJSON value.",
        "the root of a document or value as /, where JSON gives the\npointer \"\"",
        "Text numbers the values of a run from 1 (input 1, input 2);\nJSON gives their index from 0 in validation reports.",
    ] {
        assert!(output.contains(said), "{said}");
    }
    // What the topic says of --preflight, of whose root a pointer counts
    // from, and of source pull's report (choice 74).
    let output = output.replace('\n', " ");
    for said in [
        "ob invoke --preflight prints its answer, if it has one, before the error that gives its exit status.",
        "A finding's pointer is within the document (with ob validate --at, within the file), \
         and a value problem's within the value, while an example value's line, column and \
         offset give its place in the document.",
        "and ob source pull's text report, which is its summary, except with --check, where it \
         is its result.",
        // Every warning is in the report; what only the text shows is no
        // fact of the result (choice 76), nor words it holds in other members
        // (choice 77).
        "JSON carries every fact the text shows, though not words ob derives from members it \
         holds whole, such as a pull row's summary of a proposal. Each stdout report's warnings array \
         holds each warning's message and details in order. Text may group items under a shared \
         sentence. JSON lists one detail per item in those groups.",
        "When a capped warning lists more than eleven like details, text shows the first ten \
         and how many more there are. The JSON result lists every detail.",
        "A failure report can give the capped text details. Progress and questions stay text.",
        // What a failure's JSON holds beside its code (choice 77).
        "for a document ob could not read, reason, such as not-found, sign-in, http-status, \
         unreachable or deadline, status when a server answered, and retryAfter when a failed \
         URL read reports a Retry-After header",
        "ob merge, refused for its conflicts, prints them with -F json.",
        // The exit status is the run's answer, and an entry's conclusion is
        // conformance and nothing more (choice 75).
        "The exit status is the run's answer (ob help exit-codes): a validate entry's \
         conclusion is whether the document meets the rules, whatever examples, values or kind \
         data fail beside it.",
    ] {
        assert!(output.contains(said), "{said}");
    }
    // An operation's fields, whose requests go through a proxy, and what an
    // interrupted change leaves (choice 77).
    for (topic, said) in [
        (
            "obi",
            "its fields are description, deprecated, tags, aliases, input, output and examples",
        ),
        (
            "documents",
            "ob connects directly to localhost, 127.0.0.0/8 and ::1. Elsewhere ob uses \
             HTTP_PROXY, HTTPS_PROXY, ALL_PROXY and NO_PROXY (also in lowercase). \
             A proxy URL outside HTTP or HTTPS stops ob before it sends anything \
             (exit 2). ob names a proxy that refuses a connection. Delegates choose \
             their own routes.",
        ),
        (
            "openapi",
            "The built-in kinds use the loopback, proxy and TLS rules in 'ob help documents'.",
        ),
        (
            "openapi",
            r#"--input '{"payload":{"title":"Plan the release"}}'"#,
        ),
        (
            "openapi",
            r#"write "body": "*" in the binding's input map. Pull keeps this authored map."#,
        ),
        (
            "openapi",
            "A 406 report shows the Accept and Accept-Encoding sent.",
        ),
        (
            "openapi",
            "For credential-origin, the diagnostic names the scheme and the origins.",
        ),
        (
            "openapi",
            "credentialSchemes.undeclared lists stored names this operation does not declare, \
             as text for a person that can be masked.",
        ),
        (
            "documents",
            "ob names the final URL if the host or port changes, except for a same-host \
             upgrade from HTTP port 80 to HTTPS port 443.",
        ),
        (
            "output",
            "At a terminal, the hidden characters of a value or a diff (control, bidirectional, \
             tag and zero-width space characters) are shown as JSON escapes, with a line saying \
             so; piped or redirected, the bytes are exact.",
        ),
        (
            "show",
            "-F json prints the document, or the part, exactly as stored; at a terminal, hidden \
             characters show as escapes (ob help output).",
        ),
        (
            "openapi",
            concat!(
                "redirectedFrom lists earlier sent requests in order as an array of ",
                "{origin, request, status}, absent if empty.",
            ),
        ),
        (
            "documents",
            "An interrupted change removes the temporary file (.ob- and a suffix) it was \
             writing beside the document; a killed one can leave it.",
        ),
        // What a rename touches, what no check finds, and what a pull does
        // (choice 78).
        (
            "obi",
            "a schema each reference to it or into it, such as \"#/schemas/Task\" or \
             \"#/schemas/Task/properties/id\", however its JSON Pointer is spelled (%20, ~1)",
        ),
        (
            "obi",
            "It cannot find one changed too many: an embedded source holds the names pulled \
             from it, and examples and descriptions can hold the same words, so do not replace \
             a name throughout the file.",
        ),
        (
            "obi",
            "pull can follow a renamed schema through the references that already point to it.",
        ),
    ] {
        let (_, page, _) = run_in(path, &["help", topic]);
        let page: Vec<_> = page.split_whitespace().collect();
        assert!(page.join(" ").contains(said), "{topic}: {said}");
    }
    // The interfaces topic names every command a name that identifies no
    // operation is a coded failure in (choice 75).
    let (_, interfaces, _) = run_in(path, &["help", "interfaces"]);
    let interfaces = interfaces.replace('\n', " ");
    assert!(
        interfaces.contains(
            "A name that identifies no operation, given to ob invoke, ob show, ob compat, ob \
             merge or ob validate --operation, is the Operation Invoker's \
             ERR_OPERATION_NOT_FOUND."
        ),
        "{interfaces}"
    );
    let (code, stdout, stderr) = run_in(path, &["show", "nofile.json", "-F", "json"]);
    assert_eq!((code, stdout.as_str()), (Some(2), ""), "{stderr}");
    assert!(stderr.starts_with("error: "));
    let (code, stdout, _) = run_in(
        path,
        &["validate", "nofile.json", "a.obi.json", "-F", "json"],
    );
    assert_eq!(code, Some(2));
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["documents"][0]["error"]["code"],
        "ERR_DOCUMENT_UNREADABLE"
    );
    assert_eq!(report["documents"][1]["conclusion"], "conformant");
    let (code, stdout, _) = run_in(
        path,
        &[
            "validate",
            "b.obi.json",
            "--operation",
            "a",
            "--input",
            "\"x\"",
            "--input",
            "1",
            "-F",
            "json",
        ],
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(code, Some(1));
    assert_eq!(report["documents"][0]["conclusion"], "conformant");
    assert_eq!(report["documents"][0]["results"][1]["index"], 1);
    assert_eq!(
        report["documents"][0]["results"][1]["problems"][0]["location"]["pointer"],
        ""
    );
    let (_, stdout, _) = run_in(
        path,
        &[
            "validate",
            "b.obi.json",
            "--operation",
            "a",
            "--input",
            "\"x\"",
            "--input",
            "1",
        ],
    );
    assert!(
        stdout.contains("input 2    fails\n             at /: "),
        "{stdout}"
    );

    let (_, invoking, _) = run_in(path, &["help", "invoking"]);
    assert!(invoking.contains("SIGHUP (exit 129)"));
    assert!(
        invoking.replace('\n', " ").contains(
            "Ending input at a context question gives CONTEXT_REQUIRED and the challenge."
        )
    );
    assert!(invoking.lines().count() <= 150);
    let (_, codes, _) = run_in(path, &["help", "exit-codes"]);
    assert!(!codes.contains("Scripts written for diff or grep"));
    assert!(codes.contains("Scripts read ob as they read grep: 0 yes, 1 no, 2 trouble."));

    let (_, documents, _) = run_in(path, &["help", "documents"]);
    assert!(!documents.contains("and other commands refuse it"));
    // What ob does past its limit on schemas, with a document on one line,
    // and with a file that changed while it ran (round nine, D5; choice 76).
    let prose = documents.replace('\n', " ");
    for said in [
        "and the others cannot read it (exit 2).",
        "ob follows the references of a document of up to 140,000 schemas and subschemas; a \
         larger one is still validated and shown, and what needs its references says so and \
         stops.",
        "into a document on one line they insert on that line",
        "They refuse a file that changed after ob read it (exit 3, ERR_DOCUMENT_CHANGED), which \
         is the last thing they check before they replace it; the same command run again starts \
         from the file as it is now.",
    ] {
        assert!(prose.contains(said), "{said}");
    }
    assert_eq!(run_in(path, &["validate", "big.obi.json", "-q"]).0, Some(4));
    for args in [
        vec!["show", "big.obi.json"],
        vec!["fmt", "--check", "big.obi.json"],
    ] {
        let (code, _, stderr) = run_in(path, &args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.starts_with("error: cannot read big.obi.json"),
            "{stderr}"
        );
    }
}

/// A name typed where the document goes, with the document after it,
/// gets the command with the two in their places (e2e2-newcomer); a
/// missing document with nothing to swap is the plain error.
#[test]
fn swapped_document_and_name_get_the_corrected_command() {
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
    let path = dir.path();
    let document = r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#;
    std::fs::write(path.join("m.obi.json"), document).unwrap();
    for (args, hint) in [
        (vec!["show", "a", "m.obi.json"], "ob show m.obi.json a"),
        (
            vec!["show", "-F", "json", "a", "m.obi.json"],
            "ob show -F json m.obi.json a",
        ),
        (
            vec!["invoke", "a", "m.obi.json", "--input", "{}"],
            "ob invoke m.obi.json a --input '{}'",
        ),
    ] {
        let (code, stdout, stderr) = run_in(path, &args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(stdout.is_empty(), "{args:?}");
        let name = match args[1] {
            "-F" => args[3],
            name => name,
        };
        assert_eq!(
            stderr,
            format!(
                "error: {name} does not exist: there is no file of that name here, and no shortcut (ERR_DOCUMENT_UNREADABLE)\nhint: the document comes first: {hint}\n"
            ),
            "{args:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(path.join("m.obi.json")).unwrap(),
        document
    );
    for args in [
        vec!["show", "newOp", "absent.json"],
        vec!["show", "absent.json", "newOp"],
        vec!["compat", "absent.json", "m.obi.json"],
    ] {
        let (code, _, stderr) = run_in(path, &args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(
            !stderr.contains("the document comes first"),
            "{args:?}: {stderr}"
        );
    }
}

/// Choice 76: a warning line and its report entry are one call, the run's
/// warnings (src/output.rs), so no other code of ob's writes the line.
#[test]
fn only_the_runs_warnings_write_a_warning_line() {
    for (path, code) in code() {
        let [line, word] = ["\"warning:", "\"warning\""].map(|it| code.matches(it).count());
        // Once the word is the name of one of MCP's log levels, and writes no line.
        if path == *"crates/mcp-protocol/src/request.rs" {
            assert_eq!((line, word), (0, 1), "{}", path.display());
            continue;
        }
        let own = usize::from(path == *"output.rs");
        assert_eq!(line + word, own, "{}", path.display());
    }
}

/// ob's code, its own crates' included, but for tests and the example programs,
/// which are no part of ob: each file's path
/// under src or, for a crate's, under the repository, and its text.
fn code() -> Vec<(std::path::PathBuf, String)> {
    fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("tests") && !path.ends_with("examples") {
                    sources(&path, found);
                }
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") {
                found.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = root.join("src");
    let mut found = Vec::new();
    sources(&src, &mut found);
    let own = found.len();
    sources(&root.join("crates"), &mut found);
    assert!(own > 0 && found.len() > own);
    let read = |path: std::path::PathBuf| {
        let text = std::fs::read_to_string(&path).unwrap();
        let code = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let shown = path.strip_prefix(&src).or_else(|_| path.strip_prefix(root));
        (shown.unwrap().to_owned(), code.to_owned())
    };
    found.into_iter().map(read).collect()
}

/// A failed write to standard output is told apart, and a message on
/// standard error is one write (R8, STYLE S2 and S4), where they are written
/// as src/output.rs writes them, so no other code writes to either itself.
#[test]
fn only_one_writer_writes_to_each_standard_stream() {
    for (path, code) in code() {
        if path == *"output.rs" {
            continue;
        }
        // An example in a comment is a program of somebody else.
        let own = |line: &&str| !line.trim_start().starts_with("//");
        let code: String = code.split_inclusive('\n').filter(own).collect();
        for stream in ["stdout()", "stderr()"] {
            let direct = code.matches(&format!("io::{stream}")).count();
            let asked = code.matches(&format!("io::{stream}.is_terminal()")).count();
            assert_eq!(direct, asked, "{}: {stream}", path.display());
        }
        for call in ["print!(", "println!(", "print_help(", "print_long_help("] {
            assert!(!code.contains(call), "{}: {call}", path.display());
        }
    }
}

/// A completion script describes an option as its page does, whatever the
/// command that shares its name says of it.
#[test]
fn a_completion_script_describes_an_option_as_its_page_does() {
    let dir = tempfile::tempdir().unwrap();
    let completion = |shell: &str| {
        let (code, script, _) = run_in(dir.path(), &["completion", shell]);
        assert_eq!(code, Some(0), "{shell}");
        script
    };
    let (zsh, fish) = (completion("zsh"), completion("fish"));
    for (command, option, zsh_text, fish_text) in [
        (
            "invoke",
            "format",
            r"--format=[Failure or note report\: text (default) or json]",
            "Failure or note report: text (default) or json",
        ),
        (
            "source; and __fish_seen_subcommand_from pull",
            "yes",
            "--yes[Approve running what the source or binding names, without asking]",
            "Approve running what the source or binding names, without asking",
        ),
        (
            "source; and __fish_seen_subcommand_from pull",
            "context",
            "--context=[Context for this run, a JSON object, in place of the stored context]",
            "Context for this run, a JSON object, in place of the stored context",
        ),
        (
            "source; and __fish_seen_subcommand_from add",
            "context",
            r"--context=[Context for the kind'\''s check, a JSON object, in place of the stored context]",
            r"Context for the kind\'s check, a JSON object, in place of the stored context",
        ),
        (
            "source; and __fish_seen_subcommand_from pull",
            "prune",
            "--prune[Remove unmatched bindings after a full read with no unsupported omissions]",
            "Remove unmatched bindings after a full read with no unsupported omissions",
        ),
        (
            "compat",
            "format",
            r"--format=[Output format\: text or json \[default\: text\]]",
            "Output format: text or json [default: text]",
        ),
    ] {
        assert!(zsh.contains(zsh_text), "zsh: {zsh_text}");
        let line = fish.lines().find(|line| {
            line.contains(&format!("__fish_ob_using_subcommand {command}\""))
                && line.contains(&format!("-l {option} "))
        });
        assert!(
            line.is_some_and(|line| line.contains(&format!("-d '{fish_text}'"))),
            "fish: {line:?}"
        );
    }
    assert!(zsh.contains("'::part -- An operation'\\''s key or alias, or <map>/<key>:'"));
}

/// The README describes the JSONata evaluator this build contains, so its
/// links name the adapter revision this build pins.
#[test]
fn the_readme_links_to_the_pinned_adapter() {
    let manifest = include_str!("../Cargo.toml");
    let pinned = (manifest.lines())
        .find(|line| line.starts_with("openbindings-openapi = "))
        .and_then(|line| line.split_once("rev = \"")?.1.split_once('"'))
        .unwrap()
        .0;
    let linked: Vec<_> = include_str!("../README.md")
        .split("github.com/openbindings/openapi/blob/")
        .skip(1)
        .map(|link| link.split_once('/').unwrap().0)
        .collect();
    assert_eq!(linked, [pinned; 3]);
}
