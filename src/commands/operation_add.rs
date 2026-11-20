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
        "Add an example to an operation",
        EXAMPLE_GROUP,
        "ob operation example <command> [options]",
    )
    .subcommand(
        edit(
            "Add an example to an operation",
            EXAMPLE_HELP,
            "ob operation example add [options] <obi> <key> --operation <name>",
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
            "The document to change: a path or - for standard input",
            true,
            false,
        ))
        .arg(positional(
            "key",
            "The new entry's key (asked for at a terminal when omitted)",
            false,
            false,
        ))
        .arg(text("description", "A human-readable description").value_name("text"))
        .arg(boolean(
            "yes",
            "Use the supplied arguments without prompting",
        ))
        .arg(boolean("dry-run", "Write nothing and print the change"))
        .arg(format(&["text", "json"]))
}

// Both cuts keep the same syntax, options, examples and exit statuses.
macro_rules! page {
    ($full:ident, $short:ident, $intro:literal, $detail:literal, $usage:literal) => {
        pub(super) const $full: &str = concat!($intro, $detail, $usage);
        pub(super) const $short: &str = concat!($intro, $usage);
    };
}

page!(
    OPERATION_HELP,
    OPERATION_SHORT,
    r#"Add an operation

Usage: ob operation add [options] <obi> <key>

Add a named capability under <key> in operations (§5.1). The key alone
creates an empty operation. To give it a realization, add a binding
through one of the document's sources with ob binding add.
"#,
    r##"
The key and aliases must be unique across operations. Names start with an
ASCII letter, digit or underscore and can also contain dots and hyphens
(OBI-04, OBI-05). A binding or dependency refers to the operation by its
key. Tags are documentation labels.
Omitting --deprecated leaves the field absent. --deprecated=false records
an explicit false. ob binding add accepts binding data with --data. At a
terminal it can prompt from the kind's binding-data schema.

Input and output each take one JSON Schema 2020-12 object or boolean.
Give JSON inline, in @FILE or on standard input with -. The shorthand
'#/schemas/Task' writes {"$ref":"#/schemas/Task"}. Omit a side to leave
its schema unstated. true admits every JSON value and false admits none.

--examples takes a JSON object keyed by example name. An example can
give a description, an input value and an output value. All three fields
are optional. To add one sample to an existing operation, use
ob operation example add. ob validate --examples checks the samples.

At a terminal, ob asks for a missing key. --yes and inputs read from -
disable prompts. Only one argument can read standard input. The edit
keeps existing content and atomically replaces a file, or writes the
edited document to standard output for <obi> -. A different operation
under the key is refused. An identical operation is no change.

--dry-run prints a unified diff. With -F json the report holds the RFC
6902 patch, added (the new key) and locations (its value in the resulting
document). Both arrays are empty for no change. The guard checks the
proposed document even for a preview. See 'ob help documents'.
"##,
    r##"
Arguments:
  <obi>                    The document to change, a path or -
  <key>                    The new operation's key

Options:
      --description <text> Describe the capability
      --alias <name>       An additional name for the operation (repeatable)
      --tag <text>         A documentation label (repeatable)
      --deprecated         Recommend migration away from the operation
      --input <schema>     Input schema as JSON, @FILE, - or '#/schemas/Task'
      --output <schema>    Output schema in the same forms as --input
      --examples <value>   Map of named examples as JSON, @FILE or -
      --yes                Use the supplied arguments without prompting
      --dry-run            Preview the change
  -F, --format <format>    Output format, text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # In a new document created with ob init
  ob operation add tasks.obi.json createTask
  ob operation add tasks.obi.json archiveTask --alias acme.tasks.archive \
      --input @task-id.json --output '#/schemas/Task' --dry-run
  ob operation add tasks.obi.json ping --output true \
      --examples '{"ok":{"output":"pong"}}' -F json
  ob binding add tasks.obi.json ping.mcp --operation ping \
      --source mcpServer --data '{"tool":"ping"}'

Exit status:
  0    added, or an identical operation was already under <key>
  2    bad arguments, missing input, unreadable JSON or document, a URL
       as <obi>, or -F json with <obi> - unless --dry-run is given
  3    a different operation has the key, the target map is unreadable,
       the result would newly violate a rule, the file changed during
       the edit, or the document declares an unsupported version
  See 'ob help exit-codes'.
"##
);

pub(super) const EXAMPLE_GROUP: &str = r#"Add an example to an operation

Usage: ob operation example <command> [options]

An operation's examples are named samples of its caller-facing input
and output values (§5.1). ob operation show --example reads one.

Commands:
  add    Add an example to an operation

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob operation example add --help' for details.
"#;

page!(
    EXAMPLE_HELP,
    EXAMPLE_SHORT,
    r#"Add an example to an operation

Usage: ob operation example add [options] <obi> <key> --operation <name>

Add one named example under <key> in the operation's examples (§5.1).
--operation takes its key or an alias. Give the sample's description,
input or output, in any combination. An empty example is also valid.
"#,
    r#"
The example key follows the same name grammar as an operation key
(OBI-04). It is unique within this operation's examples.

Each supplied side is one caller-facing JSON value. Explicit null is a
value. Leaving out a side makes no claim about that side. A provided
value claims to satisfy the corresponding schema when the operation has
one. ob validate --examples checks that claim separately from document
conformance. ob operation show --example reads the example back.

At a terminal, ob asks for a missing example key or operation name.
--yes and inputs read from - disable prompts. Only one argument can read
standard input. The edit creates the examples map when needed, keeps
the other examples and atomically replaces a file. With <obi> - it writes
the edited document to standard output. An identical example is no
change. A different example under the same key is refused.

--dry-run prints a unified diff. With -F json the report holds the RFC
6902 patch, added (the example key) and locations (its value in the
resulting document). Both arrays are empty for no change. The guard
checks the proposed document even for a preview. See 'ob help documents'.
"#,
    r#"
Arguments:
  <obi>                    The document to change, a path or -
  <key>                    The new example's key within the operation

Options:
      --operation <name>   The operation's key or an alias (required)
      --description <text> Describe this sample
      --input <value>      One input value as JSON, @FILE or -
      --output <value>     One output value as JSON, @FILE or -
      --yes                Use the supplied arguments without prompting
      --dry-run            Preview the change
  -F, --format <format>    Output format, text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  ob operation example add tasks.obi.json receipts --operation createTask \
      --input '{"title":"File receipts"}' --output @created-task.json
  ob operation example add tasks.obi.json first --operation listTasks \
      --output '[]' --dry-run -F json
  ob operation show tasks.obi.json createTask --example receipts -F json

Exit status:
  0    added, or an identical example was already under <key>
  2    bad arguments, an unknown operation, missing input, unreadable JSON
       or document, a URL as <obi>, or -F json with <obi> - unless
       --dry-run is given
  3    the name identifies two operations, a different example has the
       key, the target is unreadable, the result would newly violate a
       rule, the file changed during the edit, or the document declares
       an unsupported version
  See 'ob help exit-codes'.
"#
);
