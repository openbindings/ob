// Generated from the ob surface draft's help pages by gen_ob_surface.py; do not edit by hand.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![
        cmd_init(),
        cmd_show(),
        cmd_validate(),
        cmd_diff(),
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
    .arg(positional(
        "obi",
        "The file to create, or - for standard output",
        true,
        false,
    ))
    .arg(text("name", "The document's name").value_name("name"))
    .arg(text("description", "The document's description").value_name("text"))
    .arg(text("interface-version", "The interface-version label").value_name("label"))
    .arg(boolean("force", "Replace an existing file"))
    .arg(format(&["text", "json"]))
}
const PAGE_INIT: &str = r####"Create a new document

Usage: ob init [options] <obi>

Create an OBI that declares OpenBindings 0.2.0 and has an empty
operations map, and write it to <obi>, laid out as ob fmt lays out a
document. Given - as <obi>, it writes the document to standard output. It
refuses to replace an existing file unless --force is given.

The options fill in the document's own fields. --interface-version sets
the interface-version label, the "version" field: the author's label for
the interface, which neither the specification nor ob interprets. It is
not the OpenBindings version the document declares, which is always
0.2.0. A label that is present must not be empty, so an empty
--interface-version is refused.

With -F json, ob init also prints the report every edit prints, holding
the patch that wrote the document (see 'ob help output').

With --name "Task Manager" and --interface-version 1.0.0, ob init writes:

  {
    "openbindings": "0.2.0",
    "name": "Task Manager",
    "version": "1.0.0",
    "operations": {}
  }

From there, add operations with ob operation add, check the result with
ob validate, or copy a shared contract's operations in with ob merge.
To start from an existing description such as an OpenAPI document, add
it as a source with ob source add and bring its operations in with
ob source pull. --force starts over, replacing an existing file.

Arguments:
  <obi>    The file to create, or - for standard output

Options:
      --name <name>                The document's name
      --description <text>         The document's description
      --interface-version <label>  The interface-version label
      --force                      Replace an existing file
  -F, --format <format>            Output format: text, or json for a report
                                   holding the patch that wrote the
                                   document [default: text]
  -h, --help                       Print help (see a summary with '-h')

Examples:
  # A document with a name and an interface-version label
  ob init tasks.obi.json --name "Task Manager" --interface-version 1.0.0

  # Print the new document instead of writing a file
  ob init - --name "Task Manager" \
    --description "Create, list and complete tasks."

  # Start from the operations of a shared contract
  ob init tasks.obi.json && ob merge tasks.obi.json acme-tasks.obi.json

  # Start from an OpenAPI description, with the built-in kind (a preview)
  ob init tasks.obi.json --name "Task Manager" \
    && ob source add tasks.obi.json httpApi --kind example.openapi@1 \
         --data '{"fetch":"https://api.example.com/openapi.json"}' \
    && ob source pull tasks.obi.json httpApi

Exit status:
  0    the document was written
  2    bad arguments, such as a URL as <obi>, an empty
       --interface-version, or -F json when <obi> is -; or a file ob
       cannot write
  3    refused: the file exists and --force was not given; nothing was
       written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_show() -> Command {
    leaf(
        "show",
        "Show what a document describes",
        PAGE_SHOW,
        "ob show [options] <obi> [<part>]",
    )
    .arg(positional(
        "obi",
        "The document: a path, - for standard input, or a URL",
        true,
        false,
    ))
    .arg(positional(
        "part",
        "An operation's key or alias, or <map>/<key>",
        false,
        false,
    ))
    .arg(format(&["text", "json"]))
}
const PAGE_SHOW: &str = r####"Show what a document describes

Usage: ob show [options] <obi> [<part>]

Print an overview of a document, or, given a part, that part in full.
-F json prints the document, or the part, exactly as stored.

The overview gives the document's name, interface-version label, declared
OpenBindings version and description; its operations, each with its
identifiers (key and aliases), its bindings and the dependencies that
consume it; then its sources, bindings, dependencies and named schemas.

<part> names one part of the document:

  createTask                      an operation, by its key or any alias
  operations/createTask           the same, by key or alias, in the form
                                  the other maps use
  bindings/createTask.http        a binding
  sources/httpApi                 a source
  dependencies/assigneeNotifier   a dependency
  schemas/Task                    a named schema

A key cannot contain / (OBI-04), so the two forms never collide, and the
second is the label ob source pull --apply takes. A part the document
does not have is a usage error (exit 2), with a suggestion when a name is
close; a name that identifies two operations is refused (exit 3), naming
both.

A part's text shows:

  operation    its key, description and tags, and whether it is
               deprecated; its aliases, the other names that identify it,
               such as the published names it carries (ob compat checks
               such claims); its input and output schemas, references as
               written, or that none is stated; its examples, each with
               the values it gives (ob validate --examples checks them);
               its bindings, each with its source and kind; and the
               dependencies that consume it, each with its kinds
  binding      the operation it binds, its source and that source's kind,
               its data, its idempotent claim, its preference, whether it
               is deprecated, and its description
  source       its kind, its description, its data, and the bindings that
               name it
  dependency   the operation it consumes, its kinds constraint and its
               description, then a hint with the command that checks a
               candidate for it, such as the OBI of a service that might
               serve it
  schema       the schema, its $id when it declares one, and every
               reference to it, each with its location

Data is shown as stored, and references as written: what a source's or a
binding's data means is read under its kind, which ob show does not
consult ('ob kind <kind>' describes a kind). For the dependency
assigneeNotifier in tasks.obi.json, the hint is:

  hint: ob compat <candidate> tasks.obi.json --dependency assigneeNotifier

<obi> is a path, - for standard input, or a URL. A bare origin such as
https://api.example.com is looked up at /.well-known/openbindings (HTTP
Discovery).

ob reads the declared version first. A text that declares a version
outside the 0.2 line is governed by that line, so ob never judges it by
0.2's rules: -F json with no part prints its bytes, unchanged, and
anything else refuses it (exit 3), as other commands do.

Any other text is read under 0.2's rules, and ob show reads drafts: a
document that does not conform is still shown, with one warning naming
the rules involved and pointing to ob validate, and any part whose shape
is wrong is shown as unreadable, with its location; the exit status is
unaffected. Input that is not a JSON object meeting OBI-01 (UTF-8, with
no byte-order mark, repeated member name or unpaired-surrogate escape)
cannot be shown: ob prints its first findings and a hint to run
ob validate (exit 2). See 'ob help documents'.

-F json prints a value rather than a report: the document's bytes exactly
as stored, or the part as stored, every value spelled exactly, with only
the indentation it had inside the document removed. An operation's
bindings and dependencies are stored elsewhere in the document, so they
are not part of it. Saving the bytes keeps a copy of a published
document, whatever line it declares. The shell empties the file it
writes before ob runs, so a fetch that fails would leave a copy you kept
empty: write a new file, and move it into place when ob succeeds.

  ob show https://api.example.com -F json > tasks.new.json \
    && mv tasks.new.json tasks.obi.json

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

  # Keep a copy of the document a service publishes
  ob show https://api.example.com -F json > published.obi.json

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
    .arg(positional(
        "obi",
        "The documents: paths, - for standard input, or URLs; with --operation, one document",
        true,
        true,
    ))
    .arg(
        text(
            "operation",
            "The operation whose values or examples to check, by key or alias",
        )
        .value_name("name"),
    )
    .arg(
        repeated(
            "input",
            "An input value to check: JSON, @FILE, or - (repeatable)",
        )
        .value_name("value"),
    )
    .arg(
        repeated(
            "output",
            "An output value to check: JSON, @FILE, or - (repeatable)",
        )
        .value_name("value"),
    )
    .arg(boolean(
        "examples",
        "Check examples instead of the document",
    ))
    .arg(boolean(
        "kinds",
        "Also check each source's and binding's data against its kind's schemas",
    ))
    .arg(boolean("quiet", "Print nothing; answer through the exit status").short('q'))
    .arg(format(&["text", "json"]))
}
const PAGE_VALIDATE: &str = r####"Check a document, values, or examples

Usage: ob validate [options] <obi>...

Check each document against the rules of OpenBindings 0.2, OBI-01 to
OBI-14, and with --kinds its sources' and bindings' data against their
kinds' schemas; or, with --operation, values against an operation's
input and output schemas; or, with --examples, the examples.

Checking documents, the default. The result for each document is one of:

  conformant                  every rule is met
  non-conformant              some rule is violated
  conformance undetermined    no rule is violated, but some rule could
                              not be decided

Each finding is one line on standard output:

  <document>:<line>:<column>: <rule>: <message> (at <pointer>)

<document> is the argument as given (<stdin> for standard input), so the
findings of several documents stay apart; line and column count from 1,
the column in characters, and <pointer> is a JSON Pointer to the place
in the document. Findings that differ only in their rule, as for a
document past an admission limit, are one finding on one line naming the
rules, such as OBI-01 to OBI-14; JSON gives it under its first rule. A
text that is not JSON is non-conformant (OBI-01), not unreadable. A
document that declares another line, or a prerelease, is refused, not
judged: see 'ob help documents'. When an OBI-06 or OBI-08 finding is a
binding or dependency that names its operation by an alias, a hint
follows it with the key: "hint: acme.tasks.listTasks is an alias of
listTasks; bindings name operations by key".

A last line for each document gives its result and the specification ob
checked it against, such as:

  tasks.obi.json: conformant (OpenBindings 0.2.0, revision c1419c9)

0.2.0 is the release of the OpenBindings specification, and c1419c9 the
revision of its text that this ob applies, as ob describe also shows.
When a document conforms, ob also checks its examples, and when any
example value fails it prints one warning pointing to ob validate
--examples. Examples are author claims, which conformance does not
judge, so the warning never changes the result or the exit status.

Checking values. --operation names the operation by key or alias. Each
--input is checked against its input schema and each --output against
its output schema, and one run may check both. A file or standard input
may hold several values separated by whitespace, each checked in turn;
only one argument may read standard input. Each result is labelled by
side and position (input 1, input 2, output 1) and is one of:

  satisfies      the value satisfies the schema
  fails          the value fails the schema; the problem is given at a
                 JSON Pointer into the value
  undefined      whether it satisfies the schema is undefined, as when
                 the answer rests on a pattern that is not an ECMA-262
                 regular expression with Unicode semantics
  no-verdict     ob could not decide, and says why: a limit reached,
                 such as the work one pattern search may take, which is
                 no verdict, not a failure; a resource absent, such as an
                 external schema, which ob names but never fetches (ob
                 schema bundle embeds it); a capability the evaluator
                 lacks; a cancellation; an evaluator failure; or an
                 evaluation it could not show to be sound
  no-schema      the operation states no schema for that side, so the
                 value neither satisfies nor fails one

undefined and no-schema are results of their own, never a reason for
no-verdict.

Checking examples. --examples checks the examples of every operation of
each document, or with --operation, of that one. An example claims that
each value it gives satisfies the schema for its side; a value given as
null is checked like any other. Each value is reported in the words
above, in one column, labelled by operation, example and side; with
several documents, each operation's line names its document first. Where
the operation states no schema for a side, the example makes no claim
there: the value is listed as no-schema and does not affect the exit
status. A failing value's problem is a finding line, its keyword in place
of the rule and <pointer> a JSON Pointer into the value.

Checking kind data. --kinds adds, to the document check, a check of each
source's data and each binding's data against the schema its kind gives
for it (what ob kind describe shows), once the document conforms: the
check ob source add and ob binding add make when they write an entry, for
data edited since. The built-in kind also checks that each binding's
target exists in a description its source embeds, warns of a target it
could not check (ob source pull --check checks it), and warns when the
operation's input and what the target takes share no JSON type; a warning
never changes the result, and in JSON it is in the binding's warnings.
Data that fails is a finding in the format above, with the kind in place
of the rule and the problem at a JSON Pointer into the data; a kind that
nothing this ob can ask describes gives that entry no verdict, and ob says
so. A document that does not conform gets its findings and result as
without --kinds, and its result line says its kind data was not checked.

Values and examples need a conformant document: a non-conformant one is
refused (exit 3), and an undetermined one gets no verdict (exit 4). For
them, one exit status covers each document: 1 if anything fails;
otherwise 4 if anything is undefined or no-verdict, or, when checking
values, no-schema; otherwise 0. A value given with --operation asks a
question that a side with no schema leaves unanswered; an example is the
document's own claim, so no examples, or a side with no schema, leaves
nothing to fail. With --kinds, a conformant document's status is 1 if
any data fails, otherwise 4 if any entry got no verdict, otherwise 0.
The document and examples checks take any number of documents, at most
one of them -, and check each in turn; --operation takes one (exit 2
otherwise), because values belong to one operation.

-q prints no report, warning or hint and answers through the exit status;
an error that stops a check still prints its error: line. -F json prints
one report whose documents array holds one entry per document, in the
order given, even for one, each with a conclusion, so a script reads the
same shape however many documents a glob matches (see 'ob help output').
A no-verdict result carries reason, the SDK's category
(unsupported-capability, conservative-preparation, resource-unavailable,
limit-exceeded, cancelled or evaluator-failure, a set the SDK may grow,
so a script treats one it does not know as no verdict for a cause it
cannot name), and code, the SDK's detail code, such as
pattern-search-work-limit or evaluation-work-limit. With --kinds, each
conformant document's entry adds kinds, one result per source and binding.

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
      --examples             Check examples instead of the document
      --kinds                Also check each source's and binding's data
                             against its kind's schemas
  -q, --quiet                Print nothing; answer through the exit status
  -F, --format <format>      Output format: text or json [default: text]
  -h, --help                 Print help (see a summary with '-h')

Examples:
  # Check a document against the rules
  ob validate tasks.obi.json

  # Check the document a service publishes, in a script
  ob validate https://api.example.com -q && echo conformant

  # In CI: check every document in a directory
  ob validate api/*.json -q

  # Check an input and a recorded output in one run
  ob validate tasks.obi.json --operation createTask \
    --input '{"title":"Plan the release"}' --output @response.json

  # Check the examples of every operation
  ob validate tasks.obi.json --examples

  # After editing a binding's data by hand: check it against its kind
  ob validate tasks.obi.json --kinds

Exit status:
  0    every document conforms, and with --kinds every entry's data
       satisfies its kind's schema; or every value checked satisfies its
       schema
  1    a document is non-conformant; with --kinds, some entry's data
       fails its kind's schema; some value fails its schema; or no OBI is
       published at an origin given
  2    bad arguments, such as --input without --operation, or a value
       that is not JSON; a name, file or URL that does not exist; a
       network failure
  3    refused: a document declares a version outside the 0.2 line; for
       values and examples, a document is non-conformant
  4    no verdict: a document is undetermined; or nothing fails, but a
       kind could not be asked, a result is undefined or no-verdict, or,
       for values, a side has no schema to check
  With several documents, the most serious status wins: 2, then 3, then
  1, then 4, then 0.
  See 'ob help exit-codes'."####;

pub(super) fn cmd_diff() -> Command {
    leaf(
        "diff",
        "Show what changed between two documents",
        PAGE_DIFF,
        "ob diff [options] <before> <after>",
    )
    .arg(positional(
        "before",
        "The earlier document: a path, -, or a URL",
        true,
        false,
    ))
    .arg(positional(
        "after",
        "The later document: a path, -, or a URL",
        true,
        false,
    ))
    .arg(boolean(
        "patch",
        "Print an RFC 6902 JSON Patch from <before> to <after>",
    ))
    .arg(boolean(
        "exit-code",
        "Exit 1 when the documents differ, other than in changes reported as reordered",
    ))
    .arg(format(&["text", "json"]))
}
const PAGE_DIFF: &str = r####"Show what changed between two documents

Usage: ob diff [options] <before> <after>

List the differences between two documents, part by part: the
document's own fields, then operations, sources, bindings, dependencies
and schemas. Each change names the part and its key, says whether it was
added, removed, changed or reordered, and gives a JSON Pointer to what
changed.

The documents are compared as JSON values, so layout, field order and
the spelling of a number (1.0 and 1) are not differences. ob fmt settles
layout and the order of the fields the specification defines; it keeps
number spelling (ob fmt --canonical writes one spelling, for hashing).
Array order is a difference, except in aliases, tags and kinds, whose
order means nothing to the specification: there a reorder, or for tags a
repetition (a repeated tag adds nothing), is reported as reordered, not
changed. --patch still turns <before> into <after> exactly.

ob diff reports differences only, not whether they matter to anyone who
calls the operations. ob compat <after> <before> checks that, treating
<before> as the shared contract: whether <after> still serves the callers
of <before>, and, for an operation that no binding or dependency names,
also whether an implementation of <before> serves the callers of <after>.
It says whose callers each difference breaks. When a change may matter to
callers, a hint after the differences gives that command.

--patch prints the differences as an RFC 6902 JSON Patch that turns
<before> into <after>; ob patch applies it to this or another document.
Each replace and remove follows a test of the value <before> holds
there, so on a copy that differs there the patch fails and writes
nothing; an add tests nothing, since RFC 6902 cannot test for absence.
--exit-code makes the run a predicate: exit 1 when the documents differ,
0 when they do not. A change reported as reordered does not count, so a
CI gate does not fail over an order the specification gives no meaning.

-F json prints the differences as a report. Each change also carries the
exact values as stored: oldValue when it was removed, changed or
reordered, and newValue when it was added, changed or reordered; each is
absent when that side is absent.

Each argument is a path, -, or a URL; at most one may be -. Like ob show,
ob diff reads drafts, with one warning for each document that does not
conform: see 'ob help documents'.

Arguments:
  <before>    The earlier document: a path, -, or a URL
  <after>     The later document: a path, -, or a URL

Options:
      --patch              Print an RFC 6902 JSON Patch from <before> to
                           <after>
      --exit-code          Exit 1 when the documents differ, other than
                           in changes reported as reordered
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # What changed between two versions
  ob diff tasks.obi.json tasks-next.obi.json

  # What changed since the last commit
  git show HEAD:tasks.obi.json | ob diff - tasks.obi.json

  # The change as a patch, to apply elsewhere with ob patch
  ob diff tasks.obi.json tasks-next.obi.json --patch > changes.json

  # In CI: fail when the published document differs from yours
  ob diff https://api.example.com tasks.obi.json --exit-code

Exit status:
  0    done; with --exit-code, the documents do not differ, other than
       in changes reported as reordered
  1    with --exit-code, the documents differ in a change that is not
       reordered; or no OBI is published at an origin given
  2    bad arguments, a file or URL that does not exist, input ob cannot
       read, or a network failure
  3    refused: a document declares a version outside the 0.2 line
  See 'ob help exit-codes'."####;

pub(super) fn cmd_compat() -> Command {
    leaf("compat", "Check a document against a shared contract", PAGE_COMPAT, "ob compat [options] <obi> <shared-contract>")
        .arg(positional("obi", "The document to check: a path, -, or a URL; with --dependency, the candidate", true, false))
        .arg(positional("shared-contract", "The shared contract: a path, -, or a URL; with --dependency, the document that declares it", true, false))
        .arg(repeated("operation", "Check only this operation of the shared contract, by key or alias (repeatable)").value_name("name"))
        .arg(choice("check-as", "Check an operation with neither bindings nor dependencies as realized, consumed, or both", &["realized", "consumed", "both"]).default_value("both"))
        .arg(text("dependency", "Check <obi> as a candidate for this dependency of <shared-contract>").value_name("key"))
        .arg(boolean("quiet", "Print nothing; answer through the exit status").short('q'))
        .arg(format(&["text", "json"]))
}
const PAGE_COMPAT: &str = r####"Check a document against a shared contract

Usage: ob compat [options] <obi> <shared-contract>

Check <obi> against a shared contract: for each operation of the shared
contract, which of <obi>'s operations its published names identify, and
whether their input and output schemas are compatible under the
comparison profile OB-2020-12. With --dependency, check instead whether
<obi> can serve a dependency that <shared-contract> declares.

A shared contract is a set of operations published for others to adopt,
such as another OBI. Its operations' keys and aliases are published
names: an operation of <obi> that carries one, as its key or as an
alias, claims to correspond to the operation it names. The report's
published name is the one that identified the operation: <obi>'s key
when it is one of them, otherwise the alias it carries. Where several of
<obi>'s operations carry names of one operation, each is checked and
listed. Operations that carry no published name of the shared contract
are not part of the check; --operation limits it to the shared
contract's operations it names.

Each pair is checked the way <obi> uses its operation:

  realized   it has bindings: it must accept every input the shared
             contract allows, and return only outputs it allows, or it
             breaks the callers of <shared-contract> served by <obi>
  consumed   a dependency names it: it must send only inputs the
             shared contract accepts, and take every output it allows,
             or it breaks the callers of <obi> served by an
             implementation of <shared-contract>

An operation with both bindings and dependencies is checked both ways;
one with neither, as --check-as says: realized, consumed, or both (the
default). A side for which either operation states no schema is not
compared. A row that is not compatible says, per side, whose callers
its definite differences break, then whose its undecided ones may; in an
<obi> with bindings, a row notes an operation with no binding.

Any OBI can serve as the shared contract. To check a new version of a
document, compare the new with the old: ob compat new.obi.json
old.obi.json. An operation renamed with its old key kept as an alias
still corresponds. An unbound contract's operations are checked both
ways by default: as realized, whether the new version serves existing
callers; as consumed, whether existing implementations serve callers of
the new one. When only the second fails, a hint gives --check-as
realized, which asks the first alone.

An operation of the shared contract that no operation of <obi> carries is
missing, and counts as incompatible: it breaks the callers of
<shared-contract> served by <obi>, even if removed on purpose. When <obi>
is a path, two hints, for all missing operations, give the ways to serve
them: copy them in without bindings, or alias one of yours to a name.

  ob merge <obi> <shared-contract> --operation <name> --no-bindings
  ob merge <obi> <shared-contract> --operation <name> --onto <operation>

The result is incompatible when anything is, a missing operation
included; otherwise indeterminate when any comparison is indeterminate
or errored; otherwise compatible. An operation checked on several sides
combines them the same way. The exit status follows the result, so a
definite incompatibility beside an indeterminate comparison exits 1, and
the report still lists each operation's verdict and each side's result.

A keyword the profile does not decide, such as pattern, not or oneOf,
makes a comparison indeterminate where the two schemas differ (identical
positions are compatible, whatever keywords they use). What the profile
treats as an error rather than a verdict (a reference cycle, or an
external schema, which ob never fetches) ob reports as error, apart from
indeterminate, naming the cause; it counts as indeterminate does. Each
difference is said in plain words, at the JSON Pointer where it was
found, with its cause where the documents give one, such as a property
one side requires and the other forbids with additionalProperties:
false; an indeterminate pair's hint shows the two operations, to judge
by hand.

With -F json, the report adds profileVersion, and each identified
operation's entry adds unbound, true when it has neither bindings nor a
dependency. Each issue is missing, input-incompatible,
output-incompatible, outside-profile, unresolved or comparison-error,
with checkedAs (the side, as above), slot (input or output), pointer
(the position as a JSON Pointer into the slot's schema, "" at its root),
detail (the words the text prints) and locations: where each document
states that position, or where the shared contract states a missing
operation, each a location (ob help output) with the document's name.

A missing operation's JSON entry carries the two merge commands as
remedies, each as command, the display string quoted for the shell, and
argv, its arguments, ob first, with each placeholder, such as
<operation>, an element of its own.

--dependency checks a candidate for a dependency; <shared-contract> is
then the document that declares the dependency, and <obi> the candidate,
such as the OBI of a service that might serve it:

  ob compat <candidate> <document> --dependency <key>

ob reads the operation the dependency consumes, and its kinds, and
checks each operation of <obi> that one of that operation's published
names identifies, always as realized, since the candidate's bindings
would carry the calls. It lists that operation's bindings, each with its
source's kind, and marks those that meet the dependency's kinds: the
source's kind is the same string as one of them. A dependency without
kinds accepts every kind.

An operation serves when it has a binding that meets the kinds and its
comparison is compatible. It cannot serve when no binding meets the
kinds, or when the comparison is incompatible. Otherwise it gives no
verdict. A dependency needs one realization, so the answer is yes (exit
0) when some operation serves; no verdict (exit 4) when none serves and
some gives no verdict; and no (exit 1) otherwise, including when no
operation corresponds.

With -F json, the report adds dependency (its key, its operation, its
kinds when stated, and answer: serves, cannot-serve or no-verdict, which
decides the exit status), and each operation's entry adds serving (the
same three values) and its bindings (key, source, kind, meetsKinds). The
top-level verdict stays the profile's summary of the comparisons, which
is not the dependency's answer: scripts read dependency.answer, and the
text prints the answer line in place of the verdict line. There
are no merge hints or remedies here: they would edit the candidate. The
check reads only the two documents; whether this ob can invoke such a
binding is a question for ob kind list. --dependency does not combine
with --operation or --check-as.

Both documents must conform: see 'ob help documents'. Each argument is a
path, -, or a URL; at most one may be -. -q prints no report, warning or
hint and answers through the exit status; an error that stops the check
still prints its error: line.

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

  # A new version of an unbound shared contract, checked as realized
  ob compat acme-tasks-v3.obi.json acme-tasks.obi.json --check-as realized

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
  2    bad arguments, such as --dependency with --operation; a name,
       file or URL that does not exist, such as a dependency key
       <shared-contract> does not have; input ob cannot read; a network
       failure
  3    refused: a document is non-conformant or declares a version
       outside the 0.2 line
  4    indeterminate, a comparison that errored included, and nothing is
       incompatible or missing; with --dependency, no operation serves and
       some gives no verdict; or a document's conformance is undetermined
  See 'ob help exit-codes'."####;

pub(super) fn cmd_merge() -> Command {
    leaf("merge", "Bring operations in from another document", PAGE_MERGE, "ob merge [options] <obi> <from>")
        .arg(positional("obi", "The document to change: a path, or - for standard input", true, false))
        .arg(positional("from", "The document to copy from: a path, -, or a URL", true, false))
        .arg(repeated("operation", "Merge only this operation of <from>, named by key or alias (repeatable)").value_name("name"))
        .arg(text("onto", "Add the --operation name as an alias of this operation of <obi>, instead of copying").value_name("operation"))
        .arg(choice("check-as", "Check an operation of <obi> with neither bindings nor dependencies as realized, consumed, or both", &["realized", "consumed", "both"]).default_value("both"))
        .arg(boolean("no-bindings", "Bring in no bindings or sources"))
        .arg(boolean("ours", "Where the documents conflict, keep what <obi> has"))
        .arg(boolean("theirs", "Where the documents conflict, take what <from> has"))
        .arg(boolean("dry-run", "Write nothing; print the change"))
        .arg(format(&["text", "json"]))
}
const PAGE_MERGE: &str = r####"Bring operations in from another document

Usage: ob merge [options] <obi> <from>

Copy operations from <from> into <obi>, with the named schemas, bindings
and sources they need. Each keeps its key and aliases, so an operation
copied from a shared contract claims correspondence with it. --ours or
--theirs settles a conflict, and --onto instead adds a shared contract's
name to an operation you already have.

A copied operation brings every named schema its input and output
schemas reach through references, transitively; its bindings; and the
sources those bindings go through. Dependencies are not copied: each is a
consumption point of the software <from> describes. --operation limits
the merge to the operations it names, by key or alias in <from>.
--no-bindings copies operations and their schemas without bindings or
sources.

ob never rebinds a copied reference silently, and never rewrites one. A
reference can reach into another operation of <from>, by JSON Pointer,
such as #/operations/listTasks/output, or through an $id declared there.
When the result keeps <obi>'s own version of that operation (it is not
being copied, it is skipped as already compatible, or --ours keeps it),
<obi> must hold an identical schema at that place, or under that $id.
Otherwise ob refuses (exit 3) and names the reference; when the operation
was not being copied, it hints --operation with that operation, which
then follows the conflict rules below.

Named schemas follow the same rule where <obi> already holds a key with
different content. --ours keeps <obi>'s schema, so a copied operation
that reaches it would reach a different contract than it does in
<from>: ob refuses (exit 3), names the reference, and hints ob schema
rename to make room. --theirs takes <from>'s schema, so it refuses
(exit 3) when operations outside the merge use the schema, and names
them: --operation limits the merge, and their contracts must not change
behind it. Its hint gives two ways on: ob schema rename one side's
schema first, or name those operations with --operation too, when
<from> has them. Identity decides, not compatibility: a compatible
schema is still a different contract.

Where <obi> already has an entry (the same key; for an operation, one
that the incoming operation's key or one of its aliases identifies):

  - an identical entry is left as it is;
  - an operation whose input and output schemas are already compatible
    with the incoming one's, checked as ob compat checks them (see
    --check-as below), is skipped as already compatible;
  - anything else, an indeterminate comparison included, is a conflict.
    ob lists every conflict and writes nothing, unless you choose a side:
    --ours keeps what <obi> has, --theirs takes what <from> has.

A source key both documents hold, with different data, is refused either
way (exit 3): --ours would re-point <from>'s bindings at <obi>'s source,
and --theirs would swap the source under <obi>'s bindings, and either
changes what a binding's data is read against. ob names the key and
hints ob source rename in <from> to make room, as for a named schema. An
identical source is left as it is.

When an incoming operation's identifiers identify more than one
operation of <obi>, ob refuses (exit 3) and names them.

Where the match was by alias and the keys differ, --theirs keeps <obi>'s
key, so the bindings and dependencies that name it stay valid, and takes
<from>'s other fields. By key or by alias, the operation keeps its own
aliases and gains every identifier <from> gives it, its key and its
aliases, except the kept key, so each name that identified it in either
document still identifies it. There is no option to replace the aliases
instead: like git's -X theirs, --theirs settles only what conflicts, and
dropping a name stays an edit of your own. The summary lists the fields of
each replaced operation, binding or source that the entry taken from
<from> does not have, and a warning names each binding <obi> keeps for
an operation whose schemas --theirs changed, with ob source pull --check.

An operation <obi> already has, left as identical or skipped as already
compatible, still brings the bindings <from> has for it, and the sources
they go through, unless --no-bindings, when the two operations are
compatible both ways: <obi>'s as a realization of <from>'s, and <from>'s
as a realization of <obi>'s. A binding claims to carry out <from>'s
operation; attached to <obi>'s, it must take <obi>'s inputs and stay
inside <obi>'s outputs, which only the second comparison establishes.
When that comparison is not compatible, merge brings no binding for the
operation, says so, and hints --theirs, which takes <from>'s schemas, or
ob binding add. Binding and source keys that collide follow the conflict
rules above. Every binding merge brings in for an operation matched by
alias, copied with it under --theirs or brought in this way, is written
to name <obi>'s key, as ob operation rename rewrites references. What a
binding's data refers to is read under its source's kind: merge copies
the data as it is and follows nothing inside it.

--onto claims correspondence for an operation you already have, instead
of copying. It takes exactly one --operation, and adds the name given
there as an alias of the <obi> operation that --onto names, copying
nothing else. ob first compares the two operations' input and output
schemas as ob compat does. It refuses when the comparison establishes
that they are incompatible, and prints a hint with the ob patch command,
the patch given inline, that adds the alias directly, as your own claim,
which ob does not check; there is no --force, so --onto always makes a
checked claim. It goes ahead with a warning when the comparison is
indeterminate: carrying a name is the author's claim, and only an
established incompatibility rules it out. It also refuses a name that
already identifies another operation of <obi>, since no name may identify
two operations (OBI-05); its hints free the name (remove or rename that
operation) or, if it has no binding, bind it instead.

--check-as has ob compat's meaning (see 'ob help compat'), and applies
to the skip check above, to the both-ways check for bindings, and to
--onto.

Both documents must conform, because merging relies on what they mean:
see 'ob help documents'. Like every edit, merge never writes a result
that violates a rule, warns about an example it makes fail, and changes
<obi> in place, or filters - to standard output (only one of <obi> and
<from> may be -); --dry-run prints the change instead of writing it.

A summary on standard error says what was added, what was skipped as
already compatible, which bindings were not brought, which entries were
replaced, and which aliases were added. With -F json, the report adds
them as five arrays: added (the locations of the entries added, the
bindings and sources brought for operations <obi> already had included),
skipped (the keys of the operations skipped as already compatible),
bindingsSkipped (the locations in <from> of the bindings not brought,
because their operation is compatible one way only), replaced (the
locations of the entries replaced) and aliasesAdded (the locations of
the aliases added to operations <obi> already had, by --onto or
--theirs). When there is nothing to bring in, the result is "no
change".

Arguments:
  <obi>     The document to change: a path, or - for standard input
  <from>    The document to copy from: a path, -, or a URL

Options:
      --operation <name>   Merge only this operation of <from>, named by
                           key or alias (repeatable)
      --onto <operation>   Add the --operation name as an alias of this
                           operation of <obi>, instead of copying
      --check-as <how>     Check an operation of <obi> with neither
                           bindings nor dependencies as realized,
                           consumed, or both [default: both]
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

  # Or claim it for an operation you already have
  ob merge tasks.obi.json acme-tasks.obi.json \
    --operation acme.tasks.deleteTask --onto removeTask

  # Preview: add what is missing, keep your own where they conflict
  ob merge tasks.obi.json acme-tasks.obi.json --ours --dry-run

  # Start a new document from a shared contract
  ob init tasks.obi.json && ob merge tasks.obi.json acme-tasks.obi.json

Exit status:
  0    merged, or "no change"
  1    no OBI is published at the origin given as <from>
  2    bad arguments, such as a URL as <obi>, --ours with --theirs, or
       --onto without exactly one --operation; a name, file or URL that
       does not exist; input ob cannot read; a network failure
  3    refused: a conflict without --ours or --theirs; a source key
       both documents hold differently; a name that identifies two
       operations of <obi>; a copied reference the result would rebind;
       --theirs replacing a schema that other operations use; --onto with
       incompatible schemas or a name that is taken; a result that would
       break a rule; or a document that does not conform or declares a
       version outside the 0.2 line; nothing was written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_bundle() -> Command {
    leaf(
        "bundle",
        "Embed the external schemas the document references",
        PAGE_BUNDLE,
        "ob bundle [options] <obi> [<uri>...]",
    )
    .arg(positional(
        "obi",
        "The document to change: a path, or - for standard input",
        true,
        false,
    ))
    .arg(positional(
        "uri",
        "Only these external schemas, by URI [default: every one]",
        false,
        true,
    ))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(format(&["text", "json"]))
}
const PAGE_BUNDLE: &str = r####"Embed the external schemas the document references

Usage: ob bundle [options] <obi> [<uri>...]

Fetch each external schema the document references (resolved against any
enclosing $id), by its URI without the fragment, and embed it under
schemas with that URI as its $id. References do not change: references to
the URI now resolve to the embedded copy, as JSON Schema's bundling
defines, so the document no longer needs that schema from outside.
External schemas that a copy references in turn are bundled too. Given
<uri> arguments, it bundles only those, and what they reference in turn.

This is the one command that fetches external schemas, and it embeds
what it fetches. Checks never fetch one, so bundling is what lets them
decide, and lets ob invoke call an operation whose input or output
schema references one. ob validate names each external schema a
conformant document references.

A document read from a URL is bundled through standard input, which
writes the result to standard output:

  ob show https://api.example.com -F json | ob bundle - > tasks.obi.json

ob fetches https and http URIs, sending no credentials of its own. It
follows redirects, never from https to http, and gives up on a retrieval
that has not finished within 30 seconds. At a terminal it prints
fetching <uri> on standard error for each schema it fetches. One run
fetches at most 100 schemas: a larger closure is refused (exit 3), so
bundle it a few URIs at a time.

It refuses a fetched schema that declares an $id other than its URI, or a
$schema other than 2020-12 (OBI-09), and names the URI and the reason.
Nothing is written, so every schema stays external; name the other URIs
to bundle them without it. A URI that cannot be fetched stops the bundle
in the same way.

Each copy's key comes from its URI, such as date-time for
https://schemas.example.com/date-time.json, made unique among the
document's schemas. Renaming the key in your editor changes nothing
else: references keep resolving through the $id.

A schema served from another URI than the one referenced, after a
redirect, is embedded under the URI that served it, and the referenced
URI gets an alias entry, {"$id": <referenced>, "$ref": <served>}, so a
reference to either resolves to the copy; the summary names both. This
holds when the fetched schema declares no absolute $id of its own. A
reference with a fragment, such as <referenced>#/properties/n, cannot
resolve through an alias, so ob refuses (exit 3) and names each one:
point them at the served URI first.

Like every command that changes a document, it changes <obi> in place,
or filters - to standard output, keeps the bytes it does not change,
refuses a result that breaks a rule the document met, and warns about an
example it makes fail (see 'ob help documents'). --dry-run still
fetches, and prints the change instead of writing it. With -F json, the
report adds the array added (the keys of the schemas embedded).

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
    .arg(positional(
        "obi",
        "The documents to format: paths, or - for standard input",
        true,
        true,
    ))
    .arg(boolean(
        "check",
        "Change nothing; exit 1 if any file would change",
    ))
    .arg(boolean(
        "canonical",
        "Print the RFC 8785 form of one document",
    ))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(
        format(&["text", "json"])
            .help("Output format: text, or json for a report of each document [default: text]"),
    )
}
const PAGE_FMT: &str = r####"Format documents

Usage: ob fmt [options] <obi>...

Rewrite each document in ob's layout: two-space indentation and ob's
field order, with every value kept exactly. --check lists the documents
that would change, and --canonical prints the RFC 8785 form of one.

ob formats OBIs only: a file that declares no OpenBindings version, such
as a package.json or a tsconfig.json, is refused (exit 3) and left as it
is. A glob that also matches such a file, as *.json may, therefore makes
the run exit 3, as ob validate finds the file non-conformant; for a CI
gate, give ob fmt the OBIs alone, such as with a glob that matches only
their names.

The root object, and each of its top-level maps that is not empty
(operations, sources, bindings, dependencies, schemas), always puts its
members one to a line, so the first member added never reflows the file.
Below them, an object or array is written on one line when that line is
at most 80 columns, and otherwise has its members one to a line.

The specification defines no layout; the layout is ob's own. The fields
of each object the specification defines come in the order its tables
list them: openbindings, name, version, description, operations,
sources, bindings, dependencies, schemas at the top; description,
deprecated, tags, aliases, input, output, examples in an operation;
kind, data, description in a source; operation, source, data,
idempotent, preference, description, deprecated in a binding; and so on
for dependencies and examples. Unknown fields, such as extensions,
follow in the order they had. Map entries (operations, sources,
bindings and the other maps) keep their order, and so do the members of
schemas, data and every other value.

ob init writes this layout. The edits do not reformat a document: they
keep its own indent unit and lay out only what they insert as ob fmt
does, in that unit (see 'ob help documents'). ob fmt is what brings a
whole document into ob's layout.

Values are kept exactly: every number and string keeps its spelling, so
1.0 stays 1.0 and 1e3 stays 1e3. Formatting never changes a value.

--check changes nothing: it prints the name of each file that would change,
with a hint that --dry-run shows each change, and exits 1 if any would.
--dry-run writes nothing and prints each change as a unified diff.
Together, --check --dry-run prints the diffs and exits 1 if any file would
change, as black --check --diff does. Without --check, a summary on
standard error says what happened to each document, as every edit does:
formatted <document>, or no change (no change to <document> when several
are given). Give - as <obi> to format standard input to standard output;
at most one <obi> may be -.

-F json prints, in place of the names or diffs, one report whose
documents array holds an entry for each document, in the order given,
as ob validate's does: document, the argument as given; change, changed
or no-change; and applied, whether fmt wrote it. A document fmt could not
format has error in their place, with its message and, where ob has one,
its code. A name in the report is a JSON string, so a file name that
holds a newline or a backslash reads back exactly. The report holds no
patch: formatting changes no value. -F json does not combine with
--canonical, nor with an <obi> of - unless --check or --dry-run is given,
since standard output then carries a document.

With several documents, ob formats each one it can, and the most serious
status wins: 2, then 3, then 1, then 0, since a document that could not
be read or was refused leaves the run incomplete.

--canonical prints the JSON Canonicalization Scheme form (RFC 8785) of one
document to standard output and writes nothing, for hashing and signing,
as the specification's canonical serialization does, so it excludes
--check and --dry-run (exit 2). JCS sorts members, removes whitespace, and
writes each number from its binary64 value, so 1.0 becomes 1, the same
number. ob refuses a document that JCS cannot carry exactly (exit 3)
rather than alter it: one with a number whose value that rendering would
change, such as 1000000000000000128, or other input RFC 8785 does not
accept, such as a number too large for binary64 or a noncharacter in a
string.

Arguments:
  <obi>...    The documents to format: paths, or - for standard input

Options:
      --check              Change nothing; exit 1 if any file would change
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
  3    refused: --canonical on a document JCS cannot carry exactly, or a
       document that declares no OpenBindings version, or one outside
       the 0.2 line
  With several documents, the most serious status wins: 2, then 3, then
  1, then 0.
  See 'ob help exit-codes'."####;
