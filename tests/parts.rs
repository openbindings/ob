//! `ob show <obi> <part>` (choice 63). Output snapshots are the console
//! commands of the surface draft's sessions that show a part (sessions.md,
//! J3, J4, J13, J16 and J26).
use openbindings::{Document, JsonValue};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("fixtures/validate/tasks.obi.json");
struct Work(TempDir);
impl Work {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
        let dir = tempfile::tempdir_in(root).unwrap();
        fs::write(dir.path().join("tasks.obi.json"), SAMPLE).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn write(&self, name: &str, data: &str) {
        fs::write(self.path().join(name), data).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path().join(name)).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        self.input(args, "")
    }
    fn input(&self, args: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.path())
            .env("OB_CONFIG_DIR", self.path().join("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(input.as_bytes())
                .ok();
        }
        child.wait_with_output().unwrap()
    }
}
fn status(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn stdout(out: &Output) -> &str {
    std::str::from_utf8(&out.stdout).unwrap()
}
fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}
fn session(w: &Work, wanted: &str) {
    let fixtures: Value =
        serde_json::from_str(include_str!("fixtures/parts-sessions.json")).unwrap();
    for c in fixtures
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["session"] == wanted)
    {
        let command = c["command"].as_str().unwrap();
        let input = command.split(" | ").next().unwrap();
        let args: Vec<_> = input
            .split_whitespace()
            .map(|word| word.trim_matches('\''))
            .collect();
        let out = w.run(&args);
        status(&out, c["status"].as_i64().unwrap() as i32);
        assert_eq!(stderr(&out), c["stderr"].as_str().unwrap(), "{command}");
        assert_eq!(stdout(&out), c["stdout"].as_str().unwrap(), "{command}");
    }
}

#[test]
fn j3_inspect_parts_and_examples() {
    session(&Work::new(), "J3");
}
#[test]
fn j4_find_identifiers() {
    session(&Work::new(), "J4");
}
#[test]
fn j26_dependency_candidate_hint() {
    session(&Work::new(), "J26");
}
#[test]
fn j13_show_the_first_pull() {
    let w = Work::new();
    let keys = ["createTask", "listTasks", "completeTask", "deleteTask"];
    let ops = keys
        .iter()
        .map(|k| format!(r#""{k}":{{"input":true,"output":true}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let bs = keys
        .iter()
        .map(|k| format!(r#""{k}.httpApi":{{"operation":"{k}","source":"httpApi"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    w.write("tasks-new.obi.json",&format!(r#"{{"openbindings":"0.2.0","name":"Task Manager","operations":{{{ops}}},"bindings":{{{bs}}},"sources":{{"httpApi":{{"kind":"example.openapi@1"}}}}}}"#));
    session(&w, "J13");
}
#[test]
fn j16_rebind_the_new_target() {
    let w = Work::new();
    let d = Document::parse(SAMPLE.replace("~1complete/post", "~1done/post"))
        .unwrap()
        .edit(&[
            openbindings::Edit::set(
                &["operations", "deleteTask"],
                JsonValue::parse("{}").unwrap(),
            ),
            openbindings::Edit::set(
                &["operations", "acme.tasks.deleteTask"],
                JsonValue::parse("{}").unwrap(),
            ),
            openbindings::Edit::set(
                &["bindings", "deleteTask.httpApi"],
                JsonValue::parse(r#"{"operation":"deleteTask","source":"httpApi"}"#).unwrap(),
            ),
        ])
        .unwrap();
    fs::write(w.path().join("tasks.obi.json"), d.as_bytes()).unwrap();
    session(&w, "J16");
}

#[test]
fn show_preserves_tokens_and_relative_indentation() {
    let w = Work::new();
    let d = "{\r\n\t\"openbindings\":\"0.2.0\",\r\n\t\"operations\": {\r\n\t\t\"x\": {\r\n\t\t\t\"x-opaque\": [1e500,\"\\u0061\",\"a b\"]\r\n\t\t}\r\n\t}\r\n}\r\n";
    for part in ["x", "operations/x"] {
        let out = w.input(&["show", "-", part, "-F", "json"], d);
        status(&out, 0);
        assert_eq!(
            stdout(&out),
            "{\r\n\t\"x-opaque\": [1e500,\"\\u0061\",\"a b\"]\r\n}\n"
        );
        assert!(stderr(&out).is_empty());
    }
}
#[test]
fn reads_drafts_with_one_warning_and_locates_unreadable_parts() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"first":{},"bad":{"aliases":5},"scalar":null},"bindings":false,"dependencies":{"ok":{"operation":"x"},"bad":{}}}"#;
    // The warning a part's view gives is the overview's, once (R3).
    let overview = w.input(&["show", "-"], d);
    let warning = stderr(&overview).lines().next().unwrap().to_owned();
    assert!(
        warning.starts_with("warning: <stdin> is non-conformant ("),
        "{warning}"
    );
    for (part, shown) in [
        (
            "bad",
            "Aliases           unreadable: <stdin>:1:67 (at /operations/bad/aliases)",
        ),
        (
            "scalar",
            "scalar   unreadable: <stdin>:1:79 (at /operations/scalar)",
        ),
        (
            "dependencies/bad",
            "bad   unreadable: <stdin>:1:147 (at /dependencies/bad)",
        ),
    ] {
        let out = w.input(&["show", "-", part], d);
        status(&out, 0);
        assert_eq!(stderr(&out), format!("{warning}\n"), "{part}");
        assert!(stdout(&out).contains(shown), "{part}: {}", stdout(&out));
    }
}
#[test]
fn refuse_unreadable_documents_and_future_versions() {
    let w = Work::new();
    for d in [
        "not JSON",
        "[]",
        "{\"a\":1,\"a\":2}",
        "{\"x\":\"\\ud800\"}",
        "\u{feff}{}",
    ] {
        let out = w.input(&["show", "-", "a"], d);
        status(&out, 2);
        assert!(stdout(&out).is_empty());
        // A document read from standard input is <obi> in a copyable command.
        assert!(stderr(&out).contains("ob validate '<obi>' lists the findings"));
    }
    // A text of another line is printed as stored only whole (R2, R6).
    let future = r#"{"openbindings":"0.3.0","operations":{"a":{}},"bad":1,"bad":2}"#;
    let whole = w.input(&["show", "-", "-F", "json"], future);
    status(&whole, 0);
    assert_eq!(stdout(&whole), future);
    for args in [
        vec!["show", "-", "a"],
        vec!["show", "-", "a", "-F", "json"],
        vec!["show", "-", "operations/a", "-F", "json"],
    ] {
        let out = w.input(&args, future);
        status(&out, 3);
        assert!(stdout(&out).is_empty());
        assert!(stderr(&out).contains("ERR_UNSUPPORTED_VERSION"), "{args:?}");
    }
}
#[test]
fn ambiguous_names_missing_parts_and_suggestions_in_the_form_typed() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["x"]},"x":{}}}"#;
    for part in ["x", "operations/x"] {
        let out = w.input(&["show", "-", part], d);
        status(&out, 3);
        // One sentence in every command, the rule before the keys (STYLE S4).
        assert!(
            stderr(&out).ends_with("\nerror: \"x\" identifies two operations (OBI-05): a, x\nhint: select an operation by its key or remove the shared alias\n"),
            "{}",
            stderr(&out)
        );
        assert!(stdout(&out).is_empty());
    }
    let d = r#"{"openbindings":"0.2.0","operations":{"c":{"aliases":["x"]},"a":{"aliases":["x"]},"x":{}}}"#;
    let out = w.input(&["show", "-", "x"], d);
    status(&out, 3);
    assert!(stderr(&out).ends_with(" identifies 3 operations (OBI-05): c, a, x\nhint: select an operation by its key or remove the shared alias\n"));
    for (part, hint) in [
        ("bindings/createTask.htp", "bindings/createTask.http"),
        (
            "dependencies/assigneNotifier",
            "dependencies/assigneeNotifier",
        ),
        ("sources/htpApi", "sources/httpApi"),
        ("schemas/Tsk", "schemas/Task"),
        ("creatTask", "createTask"),
        ("operations/creatTask", "operations/createTask"),
        (
            "operations/acme.task.listTasks",
            "operations/acme.tasks.listTasks, an alias of listTasks",
        ),
        ("schema/Task", "schemas/Task"),
    ] {
        let out = w.run(&["show", "tasks.obi.json", part]);
        status(&out, 2);
        assert!(stdout(&out).is_empty());
        assert!(
            stderr(&out).ends_with(&format!("\nhint: did you mean {hint}?\n")),
            "{part}: {}",
            stderr(&out)
        );
    }
    let out = w.run(&["show", "tasks.obi.json", "things/x"]);
    status(&out, 2);
    assert_eq!(
        stderr(&out),
        "error: no part named \"things/x\" in tasks.obi.json; a part is <map>/<key>, the map one of operations, bindings, sources, dependencies and schemas\n"
    );
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}
/// Item 5 (choice 74; ob help documents, Names): a name that names no part
/// but names another exactly gets that part as a did-you-mean, never taken
/// as given: a part of another map, a reference spelling or a pointer below
/// a part, and an operation's one binding for its key.
#[test]
fn a_name_for_another_part_is_suggested_and_never_taken() {
    let w = Work::new();
    for (part, error, hint) in [
        ("Task", "no operation named \"Task\"", "schemas/Task"),
        (
            "httpApi",
            "no operation named \"httpApi\"",
            "sources/httpApi",
        ),
        (
            "createTask.http",
            "no operation named \"createTask.http\"",
            "bindings/createTask.http",
        ),
        (
            "#/schemas/Task",
            "no part named \"#/schemas/Task\"",
            "schemas/Task",
        ),
        (
            "/schemas/Task",
            "\"/schemas/Task\" is a JSON Pointer",
            "schemas/Task",
        ),
        (
            "schemas/Task/properties/title",
            "no schema named \"Task/properties/title\"",
            "schemas/Task",
        ),
        (
            "operations/createTask/input",
            "no operation named \"createTask/input\"",
            "operations/createTask",
        ),
        (
            "bindings/completeTask",
            "no binding named \"completeTask\"",
            "bindings/completeTask.http",
        ),
    ] {
        let out = w.run(&["show", "tasks.obi.json", part]);
        status(&out, 2);
        assert!(stdout(&out).is_empty());
        assert!(
            stderr(&out).starts_with(&format!("error: {error} in tasks.obi.json"))
                && stderr(&out).ends_with(&format!("\nhint: did you mean {hint}?\n")),
            "{part}: {}",
            stderr(&out)
        );
    }
    // createTask has two bindings, so neither is suggested: the error lists
    // the bindings there are.
    let out = w.run(&["show", "tasks.obi.json", "bindings/createTask"]);
    status(&out, 2);
    assert!(
        stderr(&out).starts_with(
            "error: no binding named \"createTask\" in tasks.obi.json; it has 4 bindings\n"
        ),
        "{}",
        stderr(&out)
    );
}
#[test]
fn show_prints_multi_line_descriptions_as_lines_and_escapes_other_controls() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"description":"First.\n\nSecond \u001b[31mred\r\nthird.","examples":{"e":{"description":"x\ny","input":1}}}},"dependencies":{"d":{"operation":"a","description":"One\nTwo"}},"sources":{"s":{"kind":"k@1","description":"Three\nFour"}}}"#;
    let out = w.input(&["show", "-", "a"], d);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "a\n  First.\n\n  Second \\u001b[31mred\n  third.\n\nAliases           none\nTags              none\nInput schema      none\nOutput schema     none\nExamples          e\n                    x\n                    y\n                    input   1\nBindings          none\nDependencies      d   any\n"
    );
    let out = w.input(&["show", "-", "dependencies/d"], d);
    status(&out, 0);
    assert!(
        stdout(&out).starts_with("d\n  One\n  Two\n\n"),
        "{}",
        stdout(&out)
    );
    let out = w.input(&["show", "-", "sources/s"], d);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "s\n  Three\n  Four\n\nKind       k@1\nBindings   none\n"
    );
}

// Relations that name an operation by an alias, in a draft that breaks OBI-06
// or OBI-08, name it as surely as its key does (§5.1).
const ALIAS_NAMED: &str = r#"{
  "openbindings": "0.2.0",
  "operations": {
    "send": { "aliases": ["notifications.send"] },
    "other": {}
  },
  "sources": { "s": { "kind": "k@1" } },
  "bindings": {
    "send.s": { "operation": "notifications.send", "source": "s" }
  },
  "dependencies": { "notifier": { "operation": "notifications.send" } }
}
"#;

#[test]
fn show_counts_relations_that_name_an_operation_by_an_alias() {
    let w = Work::new();
    w.write("d.obi.json", ALIAS_NAMED);
    for name in [
        "send",
        "notifications.send",
        "operations/notifications.send",
    ] {
        let show = w.run(&["show", "d.obi.json", name]);
        status(&show, 0);
        assert!(
            stdout(&show).contains("send.s") && stdout(&show).contains("notifier"),
            "{name}"
        );
    }
    let other = w.run(&["show", "d.obi.json", "other"]);
    assert!(stdout(&other).contains("Bindings          none\n"));
}

// R3: a field whose shape is wrong is shown as unreadable, with its own
// location; the rest of its part stays readable. A draft-07 $schema in an
// input (OBI-09, and so OBI-02) used to blank the whole operation.
#[test]
fn show_keeps_readable_fields_of_an_operation_with_one_bad_field() {
    let w = Work::new();
    w.write(
        "d7.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["acme.a"],"description":"Hi","input":{"$schema":"http://json-schema.org/draft-07/schema#","type":"string"}}},"sources":{"s":{"kind":"k@1"}},"bindings":{"a.s":{"operation":"a","source":"s"}}}"#,
    );
    let out = w.run(&["show", "d7.obi.json", "a"]);
    status(&out, 0);
    let text = stdout(&out);
    for shown in ["Hi", "acme.a", "a.s", "/operations/a/input"] {
        assert!(text.contains(shown), "{shown} missing from:\n{text}");
    }
}

#[test]
fn only_the_field_or_example_with_the_wrong_shape_is_unreadable() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"description":5,"deprecated":"yes","examples":{"e":{"input":1,"zz":2},"f":{"description":3,"output":2},"g":4}},"b":{"x-tag":1}},"bindings":{"b1":{"operation":"b","source":"s","idempotent":"no","data":{"k":1}},"b2":{"operation":"b","source":"s","foo":1}},"sources":{"s":{"kind":"k@1"}},"dependencies":{"d":{"operation":"b","kinds":"k@1"}}}"#;
    let show = w.input(&["show", "-", "a"], d);
    status(&show, 0);
    assert_eq!(
        stdout(&show),
        "a\n  unreadable: <stdin>:1:58 (at /operations/a/description)\n\nAliases           none\nTags              none\nDeprecated        unreadable: <stdin>:1:73 (at /operations/a/deprecated)\nInput schema      none\nOutput schema     none\nExamples          e\n                    input   1\n                  f\n                    unreadable: <stdin>:1:133 (at /operations/a/examples/f/description)\n                    output   2\n                  g   unreadable: <stdin>:1:151 (at /operations/a/examples/g)\nBindings          none\nDependencies      none\n"
    );
    let binding = w.input(&["show", "-", "bindings/b1"], d);
    assert_eq!(
        stdout(&binding),
        "b1\n\nOperation    b\nSource       s (k@1)\nData         {\"k\":1}\nIdempotent   unreadable: <stdin>:1:232 (at /bindings/b1/idempotent)\n"
    );
    let dependency = w.input(&["show", "-", "dependencies/d"], d);
    assert!(
        stdout(&dependency).ends_with(
            "Operation   b\nKinds       unreadable: <stdin>:1:374 (at /dependencies/d/kinds)\n"
        ),
        "{}",
        stdout(&dependency)
    );
}

// Every line of a description is indented two spaces, the first too, in the
// overview and every part view, so a document cannot print a line that
// passes for ob's, or a section of its own (STYLE S9, choice 79). An empty
// line stays empty, and an example's description keeps its own indent.
#[test]
fn every_line_of_a_description_is_indented_in_every_view() {
    let w = Work::new();
    let forged =
        r#"First.\nerror: boom\n::add-mask::x\n\nOperations\n  fake   realized through fake.api"#;
    let d = format!(
        r#"{{"openbindings":"0.2.0","description":"{forged}","operations":{{"a":{{"description":"Op.\nhint: x","examples":{{"e":{{"description":"Ex\nerror: in example","input":1}}}}}}}},"sources":{{"s":{{"kind":"k@1","description":"S\nwarning: src"}}}},"bindings":{{"a.s":{{"operation":"a","source":"s","description":"B\nerror: binding"}}}},"dependencies":{{"d":{{"operation":"a","description":"D\nerror: dep"}}}}}}"#
    );
    w.write("p30.json", &d);
    let overview = w.run(&["show", "p30.json"]);
    status(&overview, 0);
    assert!(
        stdout(&overview).starts_with(
            "Unnamed interface, declares OpenBindings 0.2.0\n  First.\n  error: boom\n  ::add-mask::x\n\n  Operations\n    fake   realized through fake.api\n\nOperations\n  a   realized through a.s; consumed by d   Op.\n"
        ),
        "{}",
        stdout(&overview)
    );
    for (part, head) in [
        ("a", "a\n  Op.\n  hint: x\n\nAliases"),
        ("sources/s", "s\n  S\n  warning: src\n\nKind"),
        ("bindings/a.s", "a.s\n  B\n  error: binding\n\nOperation"),
        ("dependencies/d", "d\n  D\n  error: dep\n\nOperation"),
    ] {
        let out = w.run(&["show", "p30.json", part]);
        status(&out, 0);
        assert!(stdout(&out).starts_with(head), "{part}:\n{}", stdout(&out));
    }
    let example = stdout(&w.run(&["show", "p30.json", "a"])).to_owned();
    assert!(
        example.contains(
            "Examples          e\n                    Ex\n                    error: in example\n"
        ),
        "{example}"
    );
    for line in stdout(&overview).lines() {
        assert!(
            !line.starts_with("error:") && !line.starts_with("::"),
            "{line}"
        );
    }
}

// With findings past the SDK's retention (4096), a part past the retained
// findings is judged as surely as the first: its bad field is unreadable, and
// its neighbour stays readable.
#[test]
fn a_part_past_the_retained_findings_is_judged_as_the_first() {
    let w = Work::new();
    let mut bindings = Vec::new();
    for i in 0..10000 {
        bindings.push(format!(
            r#""b{i}": {{"operation": "a", "source": "s", "preference": "x"}}"#
        ));
        bindings.push(format!(r#""g{i}": {{"operation": "a", "source": "s"}}"#));
    }
    w.write(
        "big.obi.json",
        &format!(
            r#"{{"openbindings": "0.2.0", "operations": {{"a": {{}}}}, "sources": {{"s": {{"kind": "k@1"}}}}, "bindings": {{{}}}}}"#,
            bindings.join(", ")
        ),
    );
    let bad = w.run(&["show", "big.obi.json", "bindings/b9999"]);
    status(&bad, 0);
    assert!(
        stdout(&bad).contains("Preference   unreadable: big.obi.json:"),
        "{}",
        stdout(&bad)
    );
    let good = w.run(&["show", "big.obi.json", "bindings/g9999"]);
    status(&good, 0);
    assert!(!stdout(&good).contains("unreadable"), "{}", stdout(&good));
}

// Past even the SDK's allowance for finding pointers, an entry is asked
// about alone, and still only its bad field is unreadable.
#[test]
fn fields_past_every_retained_finding_are_still_judged_one_by_one() {
    let w = Work::new();
    // A key a Windows command line can hold, which takes 32,767 characters,
    // and findings enough that their pointers pass the SDK's 8 MiB.
    let key = "k".repeat(30_000);
    let examples: Vec<_> = (0..320)
        .map(|i| format!(r#""e{i}": {{"input": {i}, "zz": 1}}"#))
        .chain([r#""z": {"description": 3, "input": 0}"#.to_owned()])
        .collect();
    w.write(
        "long.obi.json",
        &format!(
            r#"{{"openbindings": "0.2.0", "operations": {{"{key}": {{"examples": {{{}}}}}}}}}"#,
            examples.join(", ")
        ),
    );
    let out = w.run(&["show", "long.obi.json", &key]);
    status(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("\n                  e129\n                    input   129\n"));
    assert!(text.contains(&format!("/operations/{key}/examples/z/description)\n")));
    assert_eq!(text.matches("unreadable").count(), 1);
}

// A hint that repeats the document names standard input <obi>: the
// document is not there to read again.
#[test]
fn dependency_show_on_standard_input_hints_a_document_placeholder() {
    let w = Work::new();
    let out = w.input(&["show", "-", "dependencies/assigneeNotifier"], SAMPLE);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "hint: ob compat '<candidate>' '<obi>' --dependency assigneeNotifier\n"
    );
}

// Round two (STYLE S4, J19): a missing document reads one way in every
// command, the readers' lists included.
#[test]
fn a_missing_document_does_not_exist_in_every_reader() {
    let w = Work::new();
    for args in [
        vec!["show", "nope.json"],
        vec!["show", "nope.json", "bindings/k"],
        vec!["show", "nope.json", "schemas/k"],
        vec!["validate", "nope.json"],
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            "error: nope.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init nope.json to start a new document\n",
            "{args:?}"
        );
    }
}

// Round two (STYLE S9, e2e-provider and e2e-consumer): show views print a
// JSON value one way. Up to 100 characters it stays compact on its row, as
// the draft's J3 rows; a longer one is laid out as ob fmt lays it out, each
// further line under the value column, as schema show prints a schema.
#[test]
fn show_views_print_a_long_json_value_under_its_column() {
    let w = Work::new();
    let out = w.run(&["show", "tasks.obi.json", "notifications.send"]);
    status(&out, 0);
    assert!(stdout(&out).contains(
        "Input schema      {\n                    \"type\": \"object\",\n                    \"properties\": {\n                      \"to\": { \"type\": \"string\" },\n                      \"message\": { \"type\": \"string\" }\n                    },\n                    \"required\": [\"to\", \"message\"]\n                  }\nOutput schema     {\"type\":\"object\",\"maxProperties\":0}\n"
    ), "{}", stdout(&out));
    let long = r#"{"tool":"create_task","note":"a description long enough to pass one hundred characters in all of its row"}"#;
    w.write(
        "long.obi.json",
        &SAMPLE.replace(
            r#""data": { "tool": "create_task" }"#,
            &format!(r#""data": {long}"#),
        ),
    );
    let out = w.run(&["show", "long.obi.json", "bindings/createTask.mcp"]);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "createTask.mcp\n\nOperation   createTask\nSource      mcpServer (example.mcp@1)\nData        {\n              \"tool\": \"create_task\",\n              \"note\": \"a description long enough to pass one hundred characters in all of its row\"\n            }\n"
    );
}

// Round two (STYLE S9): source show prints embedded data as every show view
// prints a JSON value, not as one long line (e2e-newcomer, e2e-consumer).
#[test]
fn source_show_prints_long_data_under_its_column() {
    let w = Work::new();
    let data = r#"{"artifact":{"openapi":"3.1.0","info":{"title":"Task Manager API","version":"1.4.0"},"paths":{"/tasks":{}}}}"#;
    let doc = SAMPLE.replace(
        r#""data": { "url": "https://api.example.com/mcp" }"#,
        &format!(r#""data": {data}"#),
    );
    w.write("embedded.obi.json", &doc);
    let out = w.run(&["show", "embedded.obi.json", "sources/mcpServer"]);
    status(&out, 0);
    assert!(stdout(&out).contains(
        "Data       {\n             \"artifact\": {\n               \"openapi\": \"3.1.0\",\n               \"info\": { \"title\": \"Task Manager API\", \"version\": \"1.4.0\" },\n               \"paths\": { \"/tasks\": {} }\n             }\n           }\n"
    ), "{}", stdout(&out));
}

// Round nine (D3): a name of one character is one edit from every other, so
// a suggestion needs something in common with the name typed.
#[test]
fn a_one_letter_name_suggests_no_other_letter() {
    let w = Work::new();
    w.write(
        "ab.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#,
    );
    let out = w.run(&["show", "ab.obi.json", "b"]);
    status(&out, 2);
    assert_eq!(
        stderr(&out),
        "error: no operation named \"b\" in ab.obi.json; it has 1 operation (ERR_OPERATION_NOT_FOUND)\n  a\nhint: choose a listed operation or give the document that declares the intended operation\n"
    );
}

// Round three (e2e2-ci, e2e2-consumer): every name that identifies nothing
// answers alike. A close name gets a suggestion; one close to nothing lists
// what there is, as ob invoke lists operations, or, past twenty keys, names
// the command that lists them.
#[test]
fn an_unknown_name_suggests_a_close_one_or_lists_what_there_is() {
    let w = Work::new();
    for (args, wanted) in [
        (
            vec!["show", "tasks.obi.json", "bindings/nope"],
            "error: no binding named \"nope\" in tasks.obi.json; it has 4 bindings\n  createTask.http\n  createTask.mcp\n  listTasks.http\n  completeTask.http\n",
        ),
        (
            vec!["show", "tasks.obi.json", "bindings/listTasks.htp"],
            "error: no binding named \"listTasks.htp\" in tasks.obi.json\nhint: did you mean bindings/listTasks.http?\n",
        ),
        (
            vec!["show", "tasks.obi.json", "dependencies/zzz"],
            "error: no dependency named \"zzz\" in tasks.obi.json; it has 1 dependency\n  assigneeNotifier\n",
        ),
        (
            vec!["show", "tasks.obi.json", "zzzz"],
            "error: no operation named \"zzzz\" in tasks.obi.json; it has 4 operations (ERR_OPERATION_NOT_FOUND)\n  createTask\n  listTasks\n  completeTask\n  notifications.send\nhint: choose a listed operation or give the document that declares the intended operation\n",
        ),
        // Round five (e2e4-dogfood F8, e2e4-newcomer C-c): a qualified key
        // typed by its last dotted segment, where one key alone ends so;
        // a transposed pair of letters is one edit; and the fallback says
        // what its list is, as J23 heads the bindings it lists.
        (
            vec!["show", "tasks.obi.json", "send"],
            "error: no operation named \"send\" in tasks.obi.json (ERR_OPERATION_NOT_FOUND)\nhint: did you mean notifications.send?\n",
        ),
        (
            vec!["show", "tasks.obi.json", "sources/zzz"],
            "error: no source named \"zzz\" in tasks.obi.json; it has 2 sources\n  httpApi\n  mcpServer\n",
        ),
        (
            vec!["show", "tasks.obi.json", "schemas/Zzzzz"],
            "error: no schema named \"Zzzzz\" in tasks.obi.json; it has 2 schemas\n  Task\n  Problem\n",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(stderr(&out), wanted, "{args:?}");
    }
    let many: serde_json::Map<String, Value> =
        (0..21).map(|i| (format!("op{i}"), json!({}))).collect();
    w.write(
        "many.obi.json",
        &json!({"openbindings":"0.2.0","operations":many}).to_string(),
    );
    let out = w.run(&["show", "many.obi.json", "zzzzzz"]);
    status(&out, 2);
    assert_eq!(
        stderr(&out),
        "error: no operation named \"zzzzzz\" in many.obi.json; it has 21 operations (ERR_OPERATION_NOT_FOUND)\nhint: ob show many.obi.json lists them\n"
    );
}
