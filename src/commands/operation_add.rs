//! Help and argument grammar for authoring operations and examples.
use super::*;

pub(super) fn operation() -> Command {
    edit(
        "Add an operation",
        OPERATION_HELP,
        "ob operation add [options] <obi> <key>",
    )
    .arg(repeated("alias", "An additional name that identifies the operation").value_name("name"))
    .arg(repeated("tag", "A documentation label").value_name("text"))
    .arg(boolean(
        "deprecated",
        "Recommend migrating away from this operation",
    ))
    .arg(text("input", "The input schema").value_name("schema"))
    .arg(text("output", "The output schema").value_name("schema"))
    .arg(text("examples", "The map of named examples").value_name("value"))
}

pub(super) fn examples() -> Command {
    group(
        "example",
        "Add examples to operations",
        EXAMPLE_GROUP,
        "ob operation example <command> [options]",
    )
    .subcommand(
        edit(
            "Add an example to an operation",
            EXAMPLE_HELP,
            "ob operation example add [options] --operation <name> <obi> <key>",
        )
        .arg(text("operation", "The operation's key or an alias").value_name("name"))
        .arg(text("input", "One caller-facing input value").value_name("value"))
        .arg(text("output", "One caller-facing output value").value_name("value")),
    )
}

fn edit(about: &'static str, page: &'static str, usage: &'static str) -> Command {
    leaf("add", about, page, usage)
        .arg(positional(
            "obi",
            "The document to change: a path, or - for standard input",
            true,
            false,
        ))
        .arg(positional(
            "key",
            "The new entry's key (required without a terminal)",
            false,
            false,
        ))
        .arg(text("description", "A human-readable description").value_name("text"))
        .arg(boolean(
            "yes",
            "Never prompt; a value not given is an error",
        ))
        .arg(boolean("dry-run", "Write nothing; print the change"))
        .arg(format(&["text", "json"]))
}

pub(super) const OPERATION_HELP: &str = r##"Add an operation

Usage: ob operation add [options] <obi> <key>

Add an operation under <key> in operations: a named capability, with
optional input and output schemas, aliases and examples. The key alone
adds an empty operation; ob binding add then gives it a realization
through one of the document's sources, or ob dependency add declares
that the software the document describes consumes it.

<key> and each --alias follow the name grammar (OBI-04) and must not
identify another operation (OBI-05); bindings and dependencies name the
operation by its key. --input and --output each take one JSON Schema
2020-12, an object or a boolean, as JSON, @FILE or -; the shorthand
'#/schemas/Task' writes {"$ref": "#/schemas/Task"}. A side left out
states no schema. --examples takes an object of named examples, each
with an optional description, input and output; ob operation example add
adds one later, and ob validate --examples checks them. --tag adds a
documentation label. --deprecated recommends migrating away, and
--deprecated=false records an explicit false.

At a terminal, ob asks for <key> when it is not given. --yes, or a value
read from -, turns prompts off, and only one argument may read standard
input. An identical operation already under <key> is no change; a
different one is refused. To change an operation that exists, such as
its description or its aliases, edit the document in your editor, then
run ob validate; scripts use ob patch (see 'ob help obi').

After adding an operation nothing uses yet, a hint gives the ob binding
add command that realizes it, through the document's source when it has
only one (ob source add first when it has none), and another the ob
dependency add command that consumes it; when a dependency already
consumes it, the hint says it needs no binding unless this document
serves it too.

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing it.
With -F json, the report adds the arrays added (the new key) and
locations (where the new operation is).

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The new operation's key (required without a terminal)

Options:
      --description <text>    The operation's description
      --alias <name>          Another name that identifies the operation
                              (repeatable)
      --tag <text>            A documentation label (repeatable)
      --deprecated            Recommend migrating away from this operation
      --input <schema>        The input schema: JSON, @FILE, -, or a
                              reference such as '#/schemas/Task'
      --output <schema>       The output schema, in the same forms
      --examples <value>      The operation's examples, an object keyed by
                              name: JSON, @FILE, or -
      --yes                   Never prompt; a value not given is an error
      --dry-run               Write nothing; print the change
  -F, --format <format>       Output format: text (with --dry-run, a
                              unified diff) or json (a report holding the
                              RFC 6902 patch that would apply, or that was
                              applied) [default: text]
  -h, --help                  Print help (see a summary with '-h')

Examples:
  # An empty operation, to bind later
  ob operation add tasks.obi.json createTask

  # With an alias and schemas, previewed
  ob operation add tasks.obi.json archiveTask --alias acme.tasks.archive \
      --input @task-id.json --output '#/schemas/Task' --dry-run

  # With an example, reported as JSON
  ob operation add tasks.obi.json ping --output true \
      --examples '{"ok":{"output":true}}' -F json

Exit status:
  0    added, or an identical operation was already under <key>
  2    bad arguments, such as no <key> without a terminal, or -F json
       without --dry-run when <obi> is -; a value that is not JSON or a
       file that does not exist; <obi> is a URL or cannot be read
  3    refused: <key> already names a different operation, operations is
       not an object, the result would break a rule, the file changed
       since ob read it, or the document declares no OpenBindings
       version, or one outside the 0.2 line; nothing was written
  See 'ob help exit-codes'."##;

pub(super) const EXAMPLE_GROUP: &str = r#"Add examples to operations

Usage: ob operation example <command> [options]

An operation's examples are named samples of the values a caller sends it
and receives from it. ob operation show --example reads one, and
ob validate --examples checks them.

Commands:
  add    Add an example to an operation

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob operation example add --help' for details."#;

pub(super) const EXAMPLE_HELP: &str = r#"Add an example to an operation

Usage: ob operation example add [options] --operation <name> <obi> <key>

Add an example under <key> to the examples of the operation --operation
names, by its key or an alias: a named sample of the values a caller sends
and receives, with an optional description.

Each of --input and --output is one value, as JSON, @FILE or -, which
claims to satisfy the operation's schema for that side; a side left out
makes no claim, and null is a value. Conformance does not judge the
claims: ob validate --examples checks them, and ob operation show
--example reads an example back. <key> follows the name grammar
(OBI-04) and is unique among the operation's examples.

At a terminal, ob asks for <key> and --operation when they are not
given. --yes, or a value read from -, turns prompts off, and only one
argument may read standard input. An identical example already under
<key> is no change; a different one is refused. To change or remove an
example, edit the document in your editor, then run ob validate; scripts
use ob patch (see 'ob help obi').

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing it.
With -F json, the report adds the arrays added (the example's key) and
locations (where the new example is).

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The new example's key (required without a terminal)

Options:
      --operation <name>      The operation, by key or alias (required
                              without a terminal)
      --description <text>    The example's description
      --input <value>         An input value: JSON, @FILE, or -
      --output <value>        An output value: JSON, @FILE, or -
      --yes                   Never prompt; a value not given is an error
      --dry-run               Write nothing; print the change
  -F, --format <format>       Output format: text (with --dry-run, a
                              unified diff) or json (a report holding the
                              RFC 6902 patch that would apply, or that was
                              applied) [default: text]
  -h, --help                  Print help (see a summary with '-h')

Examples:
  # A sample input and the output it gives
  ob operation example add tasks.obi.json receipts --operation createTask \
      --input '{"title":"File receipts"}' --output @created-task.json

  # An output alone, previewed as JSON
  ob operation example add tasks.obi.json empty --operation listTasks \
      --output '[]' --dry-run -F json

  # Read it back
  ob operation show tasks.obi.json createTask --example receipts -F json

Exit status:
  0    added, or an identical example was already under <key>
  2    bad arguments, such as no --operation without a terminal;
       --operation identifies no operation; a value that is not JSON or a
       file that does not exist; <obi> is a URL or cannot be read
  3    refused: --operation identifies two operations (OBI-05), <key>
       already names a different example, the examples are not an
       object, the result would break a rule, the file changed since ob
       read it, or the document declares no OpenBindings version, or one
       outside the 0.2 line; nothing was written
  See 'ob help exit-codes'."#;
