// Help pages and arguments, edited by hand; docs/rust-command-surface.md says how.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![
        cmd_init(),
        cmd_get(),
        cmd_show(),
        cmd_validate(),
        cmd_compat(),
        cmd_merge(),
        cmd_bundle(),
        cmd_fmt(),
    ]
}

pub(super) fn cmd_init() -> Command {
    leaf(
        "init",
        "Create a new document",
        PAGE_INIT,
        "ob init [options] <obi>",
    )
    .arg(positional("obi", true, false))
    .arg(text("name").value_name("name"))
    .arg(boolean("force"))
}
const PAGE_INIT: &str = r####"Create a new document

Usage: ob init [options] <obi>

Create an OBI that declares OpenBindings 0.2.0 and has an empty
operations map, and write it to <obi>, laid out as ob fmt lays out a
document. Given - as <obi>, it writes the document to standard output. It
refuses to replace an existing file unless --force is given.

With --name "Task Manager", ob init writes:

  {
    "openbindings": "0.2.0",
    "name": "Task Manager",
    "operations": {}
  }

The document's other fields, its description and its interface-version
label ("version", the author's label for the interface, which is not the
OpenBindings version the document declares), are written in your editor,
like everything else in it.

From there, write operations in your editor and check the result with
ob validate ('ob help obi' shows a minimal operation), or copy a shared
contract's operations in with ob merge. To start from an existing
description such as an OpenAPI document, add it as a source with
ob source add and bring its operations in with ob source pull. --force
starts over, replacing an existing file.

Arguments:
  <obi>    The file to create, or - for standard output

Options:
      --name <name>    The document's name
      --force          Replace an existing file
  -h, --help           Print help (see a summary with '-h')

Examples:
  # A document with a name
  ob init tasks.obi.json --name "Task Manager"

  # Print the new document instead of writing a file
  ob init - --name "Task Manager"

  # Start from the operations of a shared contract
  ob init tasks.obi.json && ob merge tasks.obi.json acme-tasks.obi.json

  # Start from an OpenAPI description, with a built-in kind (a preview)
  ob init tasks.obi.json --name "Task Manager" \
    && ob source add tasks.obi.json httpApi \
         --from https://api.example.com/openapi.json \
    && ob source pull tasks.obi.json httpApi

Exit status:
  0    the document was written
  2    bad arguments, such as a URL as <obi>, or a file ob cannot write
  3    refused: the file exists and --force was not given; nothing was
       written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_get() -> Command {
    leaf(
        "get",
        "Save a published document to a file",
        PAGE_GET,
        "ob get [options] <address> [<file>]",
    )
    .arg(positional("address", true, false))
    .arg(positional("file", false, false))
    .arg(boolean("force"))
    .arg(text("accept").value_name("digest"))
    .arg(format(&["text", "json"]))
}
const PAGE_GET: &str = r####"Save a published document to a file

Usage: ob get [options] <address> [<file>]

Fetch the OBI at an address and save it exactly as it was served. An
origin, such as https://api.example.com, is looked up at
/.well-known/openbindings; any other address is the document's own. The
limits, redirects and warnings are those of every command that reads a
URL (ob help documents).

ob then says how many operations the document has, which servers its
calls go to and which programs they start, as far as it can tell from
the document alone. It calls none of them.

Where the file exists, ob compares it with what the address has and says
what would change: routes and methods, servers, programs, logins,
operations gone or new, and what it cannot compare. Without --force that
is all it does. A sign-in stored for the file stays in use where its calls
stay as they were. Where a call would use one in another way, or ob cannot
tell, --force also asks at a terminal. A script is refused, and says yes
to exactly this change with the --accept that the refusal gives.

The file is yours from then on: ob starts the programs of a saved
document without asking first (ob help programs). Look at the document
before you call it.

Without <file>, the name is the last part of the address, such as
tasks.obi.json, with .obi.json added where it does not end in .json. For
an origin, or where that part cannot be a file name on every system, it
is the host's: api.example.com.obi.json, or localhost-8080.obi.json with
a port. The file is in the current folder.

A document that breaks a rule of OpenBindings is saved with a warning.
What is no OBI, or declares a version outside the 0.2 line, is not
saved. A failed or interrupted fetch leaves no file and changes none.

Arguments:
  <address>    An http or https URL: an origin or a document's address
  <file>       The file to create, or - for standard output [default:
               a name from the address]

Options:
      --force              Replace an existing file
      --accept <digest>    Make the change that a refusal gave this
                           digest for, and no other
  -F, --format <format>    Output format: text or json, a report of what
                           was saved [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # The document a service publishes, as api.example.com.obi.json
  ob get https://api.example.com

  # A document at its own address, under a name you choose
  ob get https://example.com/apis/tasks.obi.json tasks.obi.json

  # See what would change in the file you have, and write nothing
  ob get https://api.example.com tasks.obi.json

  # Fetch it again over the file you have
  ob get https://api.example.com tasks.obi.json --force

  # Print it instead of writing a file
  ob get https://api.example.com -

Exit status:
  0    the document was saved
  1    no OBI is published at the origin given
  2    bad arguments, a URL that does not exist or asks for a sign-in,
       something that is no OBI, a network failure, or a file ob cannot
       write
  3    refused: the file exists and --force was not given, a stored
       sign-in would be used in another way and nobody agreed, or the
       document declares a version outside the 0.2 line; nothing was
       written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_show() -> Command {
    leaf(
        "show",
        "Show what a document describes",
        PAGE_SHOW,
        "ob show [options] <obi> [<part>]",
    )
    .arg(positional("obi", true, false))
    .arg(positional("part", false, false))
    .arg(format(&["text", "json"]))
}
const PAGE_SHOW: &str = r####"Show what a document describes

Usage: ob show [options] <obi> [<part>]

Print an overview of a document, or, given a part, that part in full.
-F json prints the document, or the part, exactly as stored; at a
terminal, hidden characters show as escapes (ob help output).

Use a key or alias for an operation, or <map>/<key> for any part:

  createTask                     an operation by key or alias
  bindings/createTask.httpApi    a binding
  operations/createTask          an operation by key or alias
  sources/httpApi                a source
  dependencies/assigneeNotifier  a dependency
  schemas/Task                   a named schema

A draft can still be shown. ob warns about rules it breaks and marks
parts it cannot read. For another OpenBindings version line, use
-F json with no part to copy the document's bytes.

See 'ob help documents' for reading and saving documents, and
'ob help obi' for what each part shows.

Arguments:
  <obi>     The document: a path, - for standard input, or a URL
  <part>    An operation's key or alias, or <map>/<key>

Options:
  -F, --format <format>    Output format: text, or json for the document
                           or the part as stored [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # An overview of a local document
  ob show tasks.obi.json

  # One operation in full, named by its key or an alias
  ob show tasks.obi.json createTask

  # A named schema as stored, for jq and other JSON tools
  ob show tasks.obi.json schemas/Task -F json

  # What a service publishes (ob get saves it)
  ob show https://api.example.com

  # An earlier revision, read from standard input
  git show HEAD~1:tasks.obi.json | ob show -

Exit status:
  0    shown
  1    no OBI is published at the origin given
  2    bad arguments, a part the document does not have, a file or URL
       that does not exist, input ob cannot read, or a network failure
  3    refused: the document declares a version outside the 0.2 line
       (unless -F json is given with no part), or a name identifies two
       operations
  See 'ob help exit-codes'."####;

pub(super) fn cmd_validate() -> Command {
    leaf(
        "validate",
        "Check a document, values, or examples",
        PAGE_VALIDATE,
        "ob validate [options] <obi>...",
    )
    .arg(positional("obi", true, true))
    .arg(text("operation").value_name("name"))
    .arg(repeated("input").value_name("value"))
    .arg(repeated("output").value_name("value"))
    .arg(boolean("examples"))
    .arg(boolean("kinds"))
    .arg(repeated("at").value_name("pointer"))
    .arg(boolean("quiet").short('q'))
    .arg(format(&["text", "json"]))
}
const PAGE_VALIDATE: &str = r####"Check a document, values, or examples

Usage: ob validate [options] <obi>...

Check each document against the rules of OpenBindings 0.2, OBI-01 to
OBI-16, and, once it conforms, with --kinds its sources' and bindings'
data against their kinds' schemas and with --examples its examples; or,
with --operation and --input or --output, check values against an
operation's input and output schemas.

Document results:

  conformant                  every rule is met
  non-conformant              some rule is violated
  conformance undetermined    some rule could not be decided and none failed

Findings share a line when only their rule differs, naming the rules
(OBI-01 to OBI-16). The last line gives the result and the rules ob used:

  tasks.obi.json: conformant (OpenBindings 0.2.0, revision 424df1a)

Use --kinds --examples together to check both. Use --operation with
--examples for one operation's examples, or with --input or --output
to check your own values against that operation's schemas. A file or
standard input can hold several JSON values separated by whitespace.

See 'ob help validation' for findings, value results and JSON reports.

Arguments:
  <obi>...    The documents: paths, - for standard input, or URLs; with
              --operation, one document

Options:
      --operation <name>     The operation whose values or examples to
                             check, by key or alias
      --input <value>        An input value to check: JSON, @FILE, or -
                             (repeatable)
      --output <value>       An output value to check: JSON, @FILE, or -
                             (repeatable)
      --examples             Also check the examples
      --kinds                Also check each source's and binding's data
                             against its kind's schemas
      --at <pointer>         Check the OBI at this JSON Pointer in each
                             file (repeatable)
  -q, --quiet                Print nothing; answer through the exit status
  -F, --format <format>      Output format: text or json [default: text]
  -h, --help                 Print help (see a summary with '-h')

Examples:
  # Check a document against the rules
  ob validate tasks.obi.json

  # In CI: every document in a directory, and the one a service publishes
  ob validate api/*.json https://api.example.com -q

  # A release gate: the rules, the kind data and the examples in one run
  ob validate tasks.obi.json --kinds --examples

  # A test fixture that holds two OBIs
  ob validate fixture.json --at /left --at /right

  # Check an input and a recorded output in one run
  ob validate tasks.obi.json --operation getTask \
    --input '{"id":"t_1"}' --output @task.json

Exit status:
  0    every document conforms, and every kind data entry, example and
       value checked satisfies its schema
  1    a document is non-conformant; some kind data or example value
       fails its kind's check or its schema; some value fails its
       schema; or no OBI is published at an origin given
  2    bad arguments, such as --input without --operation, or a value
       that is not JSON; a name, file or URL that does not exist, or an
       --at pointer that reaches no value; a network failure
  3    refused: a document declares a version outside the 0.2 line; for
       values, the document is non-conformant
  4    no verdict: a document is undetermined; or nothing fails, but a
       kind could not be asked, a result is undefined or no-verdict, or,
       for values, a side has no schema to check
  With several documents, the most serious status wins: 2, then 3, then
  1, then 4, then 0.
  See 'ob help exit-codes'."####;

pub(super) fn cmd_compat() -> Command {
    leaf(
        "compat",
        "Check a document against a shared contract",
        PAGE_COMPAT,
        "ob compat [options] <obi> <shared-contract>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("shared-contract", true, false))
    .arg(repeated("operation").value_name("name"))
    .arg(choice("check-as", &["realized", "consumed", "both"]).default_value("both"))
    .arg(text("dependency").value_name("key"))
    .arg(boolean("quiet").short('q'))
    .arg(format(&["text", "json"]))
}
const PAGE_COMPAT: &str = r####"Check a document against a shared contract

Usage: ob compat [options] <obi> <shared-contract>

Check whether the operations in <obi> are compatible with those in
<shared-contract>, using their input and output schemas. With --dependency,
check whether <obi> can serve a dependency that <shared-contract> declares.

An operation matches if it shares a key or alias with an operation in the
shared contract. For a new version, pass the new document first and the
old one second. Keeping an old key as an alias keeps it available to
callers.

ob checks a bound operation as one that serves callers (realized). It
checks an operation named by a dependency as one that calls a service
(consumed). It checks both ways if both apply. If neither applies,
--check-as chooses the direction, or both by default.

With --dependency, a matching operation can serve if it is compatible as
realized and has a binding whose kind the dependency accepts.

See 'ob help compatibility' for matching, comparison results and reports.

Arguments:
  <obi>                The document to check: a path, -, or a URL; with
                       --dependency, the candidate
  <shared-contract>    The shared contract: a path, -, or a URL; with
                       --dependency, the document that declares it

Options:
      --operation <name>   Check only this operation of the shared
                           contract, by key or alias (repeatable)
      --check-as <how>     Check an operation with neither bindings nor
                           dependencies as realized, consumed, or both
                           [default: both]
      --dependency <key>   Check <obi> as a candidate for this dependency
                           of <shared-contract>
  -q, --quiet              Print nothing; answer through the exit status
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Which of Acme's task operations does tasks.obi.json correspond to?
  ob compat tasks.obi.json acme-tasks.obi.json

  # Does the next version break callers of this one?
  ob compat tasks-next.obi.json tasks.obi.json

  # Can the notification service serve the assigneeNotifier dependency?
  ob compat https://notify.example.com tasks.obi.json \
    --dependency assigneeNotifier

Exit status:
  0    compatible; with --dependency, some operation of <obi> serves
       the dependency: it corresponds, is compatible, and has a binding
       that meets the dependency's kinds
  1    incompatible, a missing operation included, even when another
       comparison is indeterminate or errored; with --dependency, no
       operation serves and none gives no verdict; or no OBI is
       published at an origin given
  2    bad arguments, such as --dependency with --operation; a name
       (such as a dependency key), file or URL that does not exist;
       input ob cannot read; a network failure
  3    refused: a document is non-conformant or declares a version
       outside the 0.2 line
  4    indeterminate, a comparison that errored included, and nothing is
       incompatible or missing; with --dependency, no operation serves and
       some gives no verdict; or a document's conformance is undetermined
  See 'ob help exit-codes'."####;

pub(super) fn cmd_merge() -> Command {
    leaf(
        "merge",
        "Bring operations in from another document",
        PAGE_MERGE,
        "ob merge [options] <obi> <from>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("from", true, false))
    .arg(repeated("operation").value_name("name"))
    .arg(boolean("no-bindings"))
    .arg(boolean("ours"))
    .arg(boolean("theirs"))
    .arg(boolean("dry-run"))
    .arg(format(&["text", "json"]))
}
const PAGE_MERGE: &str = r####"Bring operations in from another document

Usage: ob merge [options] <obi> <from>

Copy operations from <from> into <obi>, with the named schemas, bindings
and sources they need. Each keeps its key and aliases, so an operation
copied from a shared contract claims correspondence with it. --ours or
--theirs settles a conflict. To claim a shared contract's name for an
operation you already have instead, add the name to its aliases in your
editor; ob compat checks the claim.

Use --operation to copy selected operations. By default they bring the
named schemas their input and output reach, plus their bindings and the
sources those use. Use --no-bindings to copy just operations and schemas.
Dependencies stay in the original document.

ob leaves identical entries in place and skips operations that are
already compatible and have the schemas the incoming operations state.
If entries conflict, choose --ours to keep yours or --theirs to take
the incoming entries where possible. A source with the same key and
different data still needs an edit before the merge can proceed.

Use --dry-run to see what would change. See 'ob help merging' for
conflicts, references, aliases and reports.

Arguments:
  <obi>     The document to change: a path, or - for standard input
  <from>    The document to copy from: a path, -, or a URL

Options:
      --operation <name>   Merge only this operation of <from>, named by
                           key or alias (repeatable)
      --no-bindings        Bring in no bindings or sources
      --ours               Where the documents conflict, keep what <obi>
                           has
      --theirs             Where the documents conflict, take what
                           <from> has
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text, or json for a report
                           holding the patch that would apply (with
                           --dry-run) or that was applied [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Copy in the operation that Acme's shared contract adds
  ob merge tasks.obi.json acme-tasks.obi.json \
    --operation acme.tasks.deleteTask --no-bindings

  # Preview: add what is missing, keep your own where they conflict
  ob merge tasks.obi.json acme-tasks.obi.json --ours --dry-run

  # Start a new document from a shared contract
  ob init tasks.obi.json && ob merge tasks.obi.json acme-tasks.obi.json

Exit status:
  0    merged, or "no change"
  1    no document is published at the origin given as <from>
  2    bad arguments, a name that does not exist, or unreadable input
  3    refused, nothing written: a conflict, a reference that would
       change meaning, an unsafe schema change, or a document that
       does not conform or uses an unsupported version
  See 'ob help exit-codes'."####;

pub(super) fn cmd_bundle() -> Command {
    leaf(
        "bundle",
        "Embed the external schemas the document references",
        PAGE_BUNDLE,
        "ob bundle [options] <obi> [<uri>...]",
    )
    .arg(positional("obi", true, false))
    .arg(positional("uri", false, true))
    .arg(boolean("dry-run"))
    .arg(format(&["text", "json"]))
}
const PAGE_BUNDLE: &str = r####"Embed the external schemas the document references

Usage: ob bundle [options] <obi> [<uri>...]

Fetch each external schema the document references (one that, resolved
against any enclosing $id, neither the document nor ob holds; ob holds the
JSON Schema meta-schemas), by its URI without the fragment, and embed it
under schemas with that URI as its $id. References do not change:
references to the URI now resolve to the embedded copy, as JSON Schema's
bundling defines, so the document no longer needs that schema from
outside. External schemas that a copy references in turn are bundled too.
Given <uri> arguments, it bundles only those, and what they reference in
turn.

ob never fetches external schemas during checks or calls. Bundle the ones
your checks need first. Use --dry-run to see the proposed edit.

To bundle a published document into a local file:

  ob show https://api.example.com -F json | ob bundle - > tasks.obi.json

See 'ob help bundling' for rejected schemas, redirects and limits.

Arguments:
  <obi>         The document to change: a path, or - for standard input
  <uri>...      Only these external schemas, by URI [default: every one]

Options:
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text (with --dry-run, a unified
                           diff) or json (a report holding the RFC 6902
                           patch that would apply, or that was applied)
                           [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Embed every external schema the document references
  ob bundle tasks.obi.json

  # See what it would embed, without writing
  ob bundle tasks.obi.json --dry-run

  # Only one of them, and what it references in turn
  ob bundle tasks.obi.json https://schemas.example.com/date-time.json

Exit status:
  0    bundled, or no change (no external schema is left to embed)
  2    the arguments are wrong, such as -F json without --dry-run when
       <obi> is -; <obi> is a URL or cannot be read; a <uri> is not a
       schema the document references; or a schema cannot be fetched or
       read
  3    refused: a fetched schema declares another $id or $schema, more
       than 100 schemas to fetch, a reference with a fragment to a URI
       that redirected, the result would break another rule, or the
       document declares no OpenBindings version, or one outside the 0.2
       line; nothing was written
  130  cancelled; nothing was written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_fmt() -> Command {
    leaf(
        "fmt",
        "Format documents",
        PAGE_FMT,
        "ob fmt [options] <obi>...",
    )
    .arg(positional("obi", true, true))
    .arg(boolean("check"))
    .arg(boolean("quiet").short('q'))
    .arg(boolean("canonical"))
    .arg(boolean("dry-run"))
    .arg(format(&["text", "json"]))
}
const PAGE_FMT: &str = r####"Format documents

Usage: ob fmt [options] <obi>...

Rewrite each document in its own whitespace and ob's field order, with
every value kept exactly. --check lists the documents that would change,
and --canonical prints the RFC 8785 form of one.

ob formats OBIs only. A glob that matches a file without an OpenBindings
version makes the run exit 3. Name only the documents you want to format.
--check writes nothing and exits 1 if any file would change. Use
--dry-run for a diff, or combine the two for a check with diffs.
Give - to format standard input to standard output.

--canonical writes one document in the RFC 8785 form for hashing or
signing. ob refuses a value that form cannot represent exactly.

See 'ob help formatting' for layout, canonical JSON and reports.

Arguments:
  <obi>...    The documents to format: paths, or - for standard input

Options:
      --check              Change nothing; exit 1 if any file would change
  -q, --quiet              With --check, print nothing; answer through the
                           exit status
      --canonical          Print the RFC 8785 form of one document
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text, or json for a report of
                           each document [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Format a document in place
  ob fmt tasks.obi.json

  # In CI: list documents that need formatting, and fail if any do
  ob fmt --check tasks.obi.json acme-tasks.obi.json

  # See what formatting would change
  ob fmt tasks.obi.json --dry-run

  # In CI: the documents that need formatting, as JSON
  ob fmt --check -F json api/*.json | jq -r '.documents[]
    | select(.change == "changed") | .document'

  # A stable digest of the document's value
  ob fmt --canonical tasks.obi.json | shasum -a 256

Exit status:
  0    formatted, or already formatted; with --check, no file would
       change
  1    with --check, some file would change
  2    bad arguments, such as a URL, or --canonical with more than one
       document or with --check, --dry-run or -F json; a file that does
       not exist; input that is not JSON
  3    refused: --canonical on a document JCS cannot carry exactly; a
       document that declares no OpenBindings version, or one outside
       the 0.2 line; or a result past the admission limit
  With several documents, the most serious status wins: 2, then 3, then
  1, then 0.
  See 'ob help exit-codes'."####;
