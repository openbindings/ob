//! Bindings that describe the compiled commands without a registration.
//! The Usage file follows the parser. Each operation offers a particular
//! way of calling a command. No binding takes the value of stored context.
pub(crate) const FILE: &str = include_str!("../../docs/examples/ob.usage.kdl");

// The writer supplies the native placements for the operations with
// closed projections. All other input mappings are complete here.
pub(crate) const FILE_BINDINGS: [(&str, &str); 22] = [
    (
        "createDocument",
        r#"{"command": "init", "stdoutFraming": "json",
        "input": {"args": {"obi": {"const": "-"}}, "flags": {"name": "name"}}}"#,
    ),
    ("getDocument", r#"{"command": "get", "format": "json"}"#),
    (
        "showDocument",
        r#"{"command": "show", "format": "json",
        "input": {"args": {"obi": {"const": "-"}, "part": "part"}, "stdin": "document"}}"#,
    ),
    (
        "checkDocument",
        r#"{"command": "validate", "format": "json", "failure": [1],
        "input": {"args": {"obi": {"const": "-"}}, "stdin": "document"}}"#,
    ),
    (
        "compareDocuments",
        r#"{"command": "compat", "format": "json", "failure": [1],
        "input": {"args": {"obi": {"const": "-"}, "shared-contract": "contract"}, "stdin": "document"}}"#,
    ),
    (
        "copyOperations",
        r#"{"command": "merge", "format": "json"}"#,
    ),
    ("embedSchemas", r#"{"command": "bundle", "format": "json"}"#),
    (
        "formatDocument",
        r#"{"command": "fmt",
        "input": {"args": {"obi": {"const": "-"}}, "stdin": "document"}}"#,
    ),
    (
        "addSource",
        r#"{"command": "source add", "format": "json"}"#,
    ),
    (
        "pullSource",
        r#"{"command": "source pull", "format": "json"}"#,
    ),
    (
        "callOperation",
        r#"{"command": "invoke", "stdinFraming": "json"}"#,
    ),
    (
        "listKinds",
        r#"{"command": "kind", "format": "json", "input": {"args": {"kind": "kind"}}}"#,
    ),
    (
        "listContexts",
        r#"{"command": "context list", "format": "json", "input": {"args": {"obi": "file"}}}"#,
    ),
    ("removeContext", r#"{"command": "context remove"}"#),
    (
        "listFolder",
        r#"{"command": "list", "format": "json", "input": {"args": {"folder": "folder"}}}"#,
    ),
    ("addShortcut", r#"{"command": "shortcut add"}"#),
    ("removeShortcut", r#"{"command": "shortcut remove"}"#),
    (
        "addDelegate",
        r#"{"command": "delegate add", "format": "json"}"#,
    ),
    (
        "listDelegates",
        r#"{"command": "delegate list", "format": "json"}"#,
    ),
    ("removeDelegate", r#"{"command": "delegate remove"}"#),
    (
        "describeInterface",
        r#"{"command": "describe", "stdoutFraming": "json",
        "input": {"args": {"obi": "file"}}}"#,
    ),
    (
        "printCompletion",
        r#"{"command": "completion", "input": {"args": {"shell": "shell"}}}"#,
    ),
];
