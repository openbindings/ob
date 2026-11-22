// Generated from the ob surface draft's help pages by gen_ob_surface.py; do not edit by hand.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_source()]
}

pub(super) fn cmd_source() -> Command {
    group(
        "source",
        "Add sources and pull what they offer",
        PAGE_SOURCE,
        "ob source <command> [options]",
    )
    .subcommand(cmd_source_list())
    .subcommand(cmd_source_show())
    .subcommand(cmd_source_add())
    .subcommand(cmd_source_pull())
    .subcommand(cmd_source_rename())
    .subcommand(cmd_source_remove())
}
const PAGE_SOURCE: &str = r####"Add sources and pull what they offer

Usage: ob source <command> [options]

A source is the document's name for something its bindings realize
operations through, read under one kind: an entry under a key in sources,
with an exact kind, which names how the source's data and its bindings'
data are read, and optional data, whatever the kind defines for it: an
embedded description such as an OpenAPI document, the URL of one read on
every use, the command line of a server, or nothing at all. Bindings name
a source and carry data of their own, read under the same kind.

add puts a source in a document the way its kind describes: ob shows the
kind's own schema for the data, fills it from your answers or --data, and
has the kind check and complete the entry before writing it. pull reads a
source under its kind and brings what it offers into the document: new
operations, the schemas they need and bindings naming the source, applied
directly, with proposals for what it would change and a report of what it
left out. list, show, rename and remove work with any kind, since they
read nothing under it.

What a source's data means, and what the kind consults to read it, is the
kind's definition. ob never interprets it: it shows the kind's schemas,
records what the kind returns, and keeps the data exactly as stored.
ob kind list shows which kinds this ob supports, and for which
operations: check (ob source add), pull (ob source pull) and invoke
(ob invoke); ob help interfaces says where those names come from. The
descriptor ob consults for a kind, for its schemas and its check, is the
one of the provider ob would pull the kind with, or, where nothing pulls
it, invoke it with (ob kind --help).

Commands:
  list      List sources, with their kinds and what this ob supports
  show      Show one source
  add       Add a source, as its kind describes it
  pull      Pull what a source offers into the document
  rename    Rename a source and update the bindings that name it
  remove    Remove a source

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob source <command> --help' for details."####;

pub(super) fn cmd_source_list() -> Command {
    leaf(
        "list",
        "List sources, with their kinds and what this ob supports",
        PAGE_SOURCE_LIST,
        "ob source list [options] <obi>",
    )
    .arg(positional(
        "obi",
        "The document: a path, - for standard input, or a URL",
        true,
        false,
    ))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_LIST: &str = r####"List sources, with their kinds and what this ob supports

Usage: ob source list [options] <obi>

List each source in document order: its key, its kind, its description,
the number of bindings that name it, and which of check, pull and invoke
this ob supports for its kind, built in or through a delegate, as ob kind
list reports it. A source whose kind this ob supports for nothing is still
listed; a document may use any kind.

With -F json, the report's sources array lists the same facts in
document order: key, kind, description when stated, bindingCount, and
supports, the operations this ob supports for the kind, by their keys,
each with its provider (built-in, or a delegate's registration ID).

In a document that does not conform, ob warns once and lists a source
whose shape is wrong as unreadable, with its location (see
'ob help documents'). In JSON, such an entry is

  {"key": "<key>", "unreadable": true, "location": {...}}

and when the document's sources member is not an object, the report's
sources member, instead of an array, is

  {"unreadable": true, "location": {...}}

Arguments:
  <obi>    The document: a path, - for standard input, or a URL

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every source, its kind, and what this ob supports for it
  ob source list tasks.obi.json

  # The same, for a script
  ob source list tasks.obi.json -F json

  # The sources a service publishes
  ob source list https://api.example.com

Exit status:
  0    listed
  1    no OBI is published at the origin given
  2    the arguments are wrong, or <obi> cannot be read or fetched (a URL
       that is not found included)
  3    refused: the document declares a version outside the 0.2 line
  See 'ob help exit-codes'."####;

pub(super) fn cmd_source_show() -> Command {
    leaf(
        "show",
        "Show one source",
        PAGE_SOURCE_SHOW,
        "ob source show [options] <obi> <key>",
    )
    .arg(positional(
        "obi",
        "The document: a path, - for standard input, or a URL",
        true,
        false,
    ))
    .arg(positional("key", "The source's key", true, false))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_SHOW: &str = r####"Show one source

Usage: ob source show [options] <obi> <key>

Show one source: its kind, its description, its data exactly as stored,
and the bindings that name it. ob does not read the data under the kind
here, so show works for any kind. -F json prints the stored source
exactly.

Arguments:
  <obi>    The document: a path, - for standard input, or a URL
  <key>    The source's key

Options:
  -F, --format <format>    Output format: text, or json for the source as
                           stored [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # One source: its kind, data and the bindings that name it
  ob source show tasks.obi.json httpApi

  # The source as stored
  ob source show tasks.obi.json httpApi -F json

Exit status:
  0    shown
  1    no OBI is published at the origin given
  2    the arguments are wrong, <obi> cannot be read or fetched (a URL
       that is not found included), or no source has the key <key>
  3    refused: the document declares a version outside the 0.2 line
  See 'ob help exit-codes'."####;

pub(super) fn cmd_source_add() -> Command {
    leaf(
        "add",
        "Add a source, as its kind describes it",
        PAGE_SOURCE_ADD,
        "ob source add [options] <obi> <key>",
    )
    .arg(positional(
        "obi",
        "The document to change: a path, or - for standard input",
        true,
        false,
    ))
    .arg(positional("key", "The source's key", true, false))
    .arg(text("kind", "The exact kind; asked at a terminal when omitted").value_name("kind"))
    .arg(
        text(
            "data",
            "The source's data, as the kind's schema describes it: JSON, @FILE, or -",
        )
        .value_name("value"),
    )
    .arg(text("description", "The source's description").value_name("text"))
    .arg(boolean("replace", "Replace a source already under <key>"))
    .arg(boolean(
        "yes",
        "Run a check that executes something without asking",
    ))
    .arg(text("context", "Context for this attempt").value_name("@FILE|-"))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_ADD: &str = r####"Add a source, as its kind describes it

Usage: ob source add [options] <obi> <key>

Add a source under <key>, in the form its kind describes: ob fills the
kind's source-data schema from --data, or at a terminal from your
answers, has the kind check the entry, and writes the entry the kind
returns. ob source pull then brings in what the source offers.

ob asks the kind for its source-data schema (what ob kind describe
shows) and fills it: from --data, or at a terminal from what you enter
for the schema's titled branches and members. It then has the kind check
the entry and return the one the kind stands behind, completed as the kind defines (a
description fetched and embedded, a server's name read, a default
filled), and writes that. What the data means is the kind's; ob records
what the kind returns.

--kind names the kind, and a name close to a supported kind, such as
openapi, gets a did-you-mean; without it, at a terminal, ob lists the
kinds it supports for check and asks, and Enter takes the only one. --data
gives the data as the schema describes it: JSON, @FILE, or - for standard
input; --data null is the JSON value null. Without --data, at a terminal,
ob prompts from the schema; without a terminal, --data is required. A kind
whose sources carry no data has no source-data schema: the entry is the
kind alone, and --data is a usage error for it. --description sets the
source's description; without it, ob records the description the kind's
check derives, if any. A kind's check may need context, such as a token to
read a description behind sign-in. Stored context belongs to one exact
source entry, its key, kind and data (ob context --help), so the check
gets what is stored only for the entry it checks: with --replace, only
when the kind and data are unchanged, and never the old entry's context
for a changed one. Otherwise --context gives it for this attempt, or
ob asks at a terminal and offers to store the answer against the exact
entry it writes; without a terminal it stops (exit 3) with a hint to give
it with --context @FILE. Before a check that runs something, such as
starting a server to read it, ob says what the kind's check does and asks;
--yes answers for a script.

A source already under <key> is replaced only when you confirm at a
terminal or give --replace; one identical to what the kind writes is no
change, with or without --replace. A replaced source keeps a description
you wrote unless --description gives another. Replacing a source is how a
document takes a newer API description: ob reads nothing behind an
embedded document on its own, so bringing a new version in is your act,
and ob source pull then brings in what changed. Context stored for the
source is kept only when the new entry has the same kind and data, as when
only --description changes. A newer API description is new data, so the
context stored for the old entry is removed with it, and the summary says
so; whoever calls through the source acquires it again.

The form of the data decides what ob source pull --check compares the
bindings with. With example.openapi@1, a source in the form Reference
the document at a URL is read from the URL on every pull, so --check
sees the API as it is now. Embed the document fetched from a URL and
Embed a document you have store the document in the source, and the URL
of a fetched one is not kept, so --check compares with that copy, and a
job that checks such a source against the API re-adds it first
(ob source pull --help). ob kind describe lists each kind's forms.

The document gains one source and no operations or bindings; ob source
pull adds those, and a hint gives that command. Add needs this ob to
support the kind for check, built in or through a delegate: the descriptor
ob consults for the kind (ob kind describe) must support it. ob kind list
--supports check shows which kinds qualify. A kind this ob supports only
otherwise, such as for invoke, is refused, and the hint gives the ob
patch that writes the entry as given, unchecked (ob validate --kinds
checks its data later where it can). The kind built into this ob,
example.openapi@1, is a preview: how its operations take input, report
error responses and use credentials may change.

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run runs the check and prints the change
instead of writing it, and removes no stored context: it warns about
the context the edit would remove. With -F json, the
report adds the array added (the source's key), or replaced when a
source was replaced, and locations (where the entry is);
contextRemoved is true when stored context went with the replaced
entry, or, with --dry-run, would go.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The source's key

Options:
      --kind <kind>            The exact kind; asked at a terminal when
                               omitted
      --data <value>           The source's data, as the kind's schema
                               describes it: JSON, @FILE, or -
      --description <text>     The source's description, in place of the
                               one the kind derives
      --replace                Replace a source already under <key>
      --yes                    Run a check that executes something without
                               asking
      --context <@FILE|->      Context for the kind's check, a JSON
                               object, in place of the stored context
      --dry-run                Write nothing; print the change
  -F, --format <format>        Output format: text (with --dry-run, a
                               unified diff) or json (a report holding the
                               RFC 6902 patch that would apply, or that
                               was applied) [default: text]
  -h, --help                   Print help (see a summary with '-h')

Examples:
  # At a terminal: pick the kind, then answer its schema
  ob source add tasks.obi.json httpApi

  # In a script: an OpenAPI description at a URL, with the built-in kind
  ob source add tasks.obi.json httpApi --kind example.openapi@1 \
      --data '{"fetch":"https://api.example.com/openapi.json"}'

  # A description you already have, embedded in the form the kind takes
  jq '{artifact: .}' openapi.json | ob source add tasks.obi.json httpApi \
      --kind example.openapi@1 --data -

  # Take a newer description, then pull what changed
  ob source add tasks.obi.json httpApi --kind example.openapi@1 \
      --data '{"fetch":"https://api.example.com/openapi.json"}' --replace
  ob source pull tasks.obi.json httpApi

Exit status:
  0    the source was added or replaced, or an identical one was there
  2    bad arguments, such as no --data without a terminal, or data the
       kind's schema does not accept; <obi> is a URL or cannot be read;
       or the kind's check failed, saying what is wrong
  3    refused: <key> names a different source and --replace was not
       given, this ob supports no such kind or cannot run its check,
       the check needs context ob cannot ask for, a check that executes
       was not confirmed, the result would break a rule, or the document
       declares no OpenBindings version, or one outside the 0.2 line;
       nothing was written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_source_pull() -> Command {
    leaf(
        "pull",
        "Pull what a source offers into the document",
        PAGE_SOURCE_PULL,
        "ob source pull [options] <obi> [<key>...]",
    )
    .arg(positional(
        "obi",
        "The document to change: a path, or - for standard input",
        true,
        false,
    ))
    .arg(positional(
        "key",
        "A source to pull (repeatable); with none, every source",
        false,
        true,
    ))
    .arg(repeated("add", "Apply only the addition named by its binding").value_name("binding"))
    .arg(boolean("yes", "Confirm execution disclosed by the kind"))
    .arg(optional_value(
        "apply",
        "Apply the proposals, or the named one (repeatable)",
        "entry",
    ))
    .arg(boolean(
        "prune",
        "Remove bindings the source no longer offers",
    ))
    .arg(boolean(
        "no-reuse",
        "Never bind to an existing operation; leave such items out as conflicts",
    ))
    .arg(boolean(
        "check",
        "Write nothing; exit 1 when anything is stale, unmatched or in conflict",
    ))
    .arg(text("context", "Context for this attempt").value_name("@FILE|-"))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_PULL: &str = r####"Pull what a source offers into the document

Usage: ob source pull [options] <obi> [<key>...]

Read each source named, under its kind, and bring what it offers into the
document. New operations, the schemas they need and bindings naming the
source are added, every one unless --add names some; changes wait as
proposals for --apply, and bindings the source no longer offers for
--prune. With no <key>, every source this ob can pull is pulled.

Pull reads a source as the document holds it: an embedded description from
the document, a referenced one from where its kind says, and nothing else
(ob kind describe shows what a kind consults). With no <key>, a source
this ob cannot pull is skipped and named, with why, and the run exits 4
unless something failed; a source named by <key> is pulled or refused.

What pull writes, and what it leaves to you:

  - Additions: new operations, schemas and bindings, under keys new to
    the document, so nothing is overwritten. An offered operation under
    a key the document has is bound to the existing one when their
    input and output schemas are equal (reused); otherwise it is left
    out as a conflict, with a row naming the entry it meets, and a hint
    gives the remedy: applying a proposal of the same pull that writes
    that entry (the run then pulls again and adds it), ob binding add,
    or another key. --add
    applies only the addition it names, by its added binding
    (bindings/<key>) or its key, with the operation and schemas it
    needs, and lists the rest as what a pull would add; it takes one
    <key>. A schema the source offers only for a proposal comes with
    that proposal.
  - Proposals: a binding the source still offers but would now write
    differently (stale), a schema it offers that the document holds
    differently, or, for a kind that may refresh its own source data,
    the source entry. A proposal carries only what the kind owns (a
    binding's data, an operation's input or output schema, a schema, the
    source's data), never your description, preference or idempotent
    claim, and the kind's judgment: breaking, dangerous or non-breaking.
    --apply=<entry> applies the named one, as the report labels it:
    bindings/completeTask.http, schemas/Task, sources/httpApi. --apply
    applies every proposal but one the kind judges breaking that changes
    an operation other parts rely on: its input or output, directly or
    through a schema it reaches, where other bindings realize the
    operation or dependencies consume it. The row names them
    (createTask is also realized by createTask.mcp; affected, in JSON),
    only --apply=<entry> applies such a proposal, and applying it warns
    about them. --apply applies any other breaking proposal, since the
    source describes the operation, and its row and the closing line say
    it was breaking. An applied schema keeps your annotations (title,
    description, examples, x- extensions) wherever it still has a schema
    at that place, and warns about each one it has no place for. A
    proposal another source of the same run disagrees with is contested
    and not applied; a pull of one source with --apply=<entry> chooses.
  - Removals: a binding that nothing the source offers corresponds to
    any more (unmatched) is listed and left; --prune removes it. ob
    never removes an operation; the hint names ob operation remove when
    one has no bindings left. An entry the kind could not judge
    (unassessed) is listed with its reason and left as it is, with no
    proposal and no second binding beside it.

--prune needs a complete pull: the kind read the whole source
(exhaustive), left nothing out for want of support in this ob, and
judged every existing entry. Otherwise the pull is refused (exit 3) and
names what was missing; drop --prune to take the additions anyway.

The report goes to standard error in every mode, -F json and --check
included, in one shape: a line per source (its kind, and whether it was
read in full, exhaustive, and if not, why), a row per entry, and one
closing line, such as no change; 1 conflict left out, or applied 3
changes, which counts additions, applied proposals and pruned bindings
alike. A proposal's row says in one line what changed, then the kind's
judgment and, when ob compat's profile finds the operation incompatible,
that verdict too: (proposal, breaking; compat: incompatible for getPet).
The report lists what the source offers that pull did not represent
(omitted), with the reason: a conflict, in its row, or, in a warning
after the closing line, a rule of the kind, invalid in the source, or not
supported by this ob's implementation of the kind. Pulling
again changes nothing. --no-reuse leaves out every item that would bind to
an existing operation, listed as withheld, apart from the kind's own
conflicts. A source key or an --apply entry that names nothing gets a
did-you-mean, or the list of what there is.

--check writes nothing: it runs the pull and exits 1 when anything is
stale or unmatched, or an item is left out as a conflict, and its closing
line says what it found. What a pull would add does not fail it, so a
document that binds part of a source passes. An unassessed entry gives no
verdict (exit 4), and so, in a pull that is not complete, does an
unmatched one; a stale entry still fails, and a definite failure anywhere
in the run outranks no verdict. --check compares the bindings with the
source data the document holds: for a source embedded in the document,
that is the copy it holds, so to catch the API itself drifting, re-add
the source from its description first, as the last example does
(ob source add --help says how the forms of a kind's data differ). A
--check that passes says, in one hint per source, what it compared, in
the kind's words for the form of the data, and gives that pipeline with
<data> for the data to compare. --dry-run writes nothing and prints only
the unified diff of what a pull would apply on standard output; its
report, ending with a would apply line, goes to standard error.

A kind may need context to read a source, such as a token: ob uses what is
stored for the source's exact entry, or --context for this run in place of
it, never merged (ob context --help); at a terminal it asks, and otherwise
it stops (exit 3) and gives the ob context set command. When --apply
changes the source entry itself, the old entry's stored context is not
kept, and an answer acquired at a terminal is offered for storing only
against the exact entry ob writes. A pull that runs something the source's
data names, such as a server, is confirmed first, with what ob kind
describe says the pull does; --yes answers for a script.

Pull relies on what the document means, so it refuses a document that is
non-conformant or whose conformance is undetermined (exit 3), and never
writes a result that violates a rule. Like every edit, it changes <obi>
in place, or filters - to standard output (see 'ob help documents').
With -F json, the report holds the patch applied and, per source, the
pull's report exactly as the kind returned it (added, existing with each
entry's status, omitted, exhaustive, limitation), with ob's members
beside it: appliedProposals, pruned, withheld, affected, contested,
compatibility, reportAfterApply (the pull made again after --apply),
droppedAnnotations and skipped. With --check, nothing was applied and
there is no patch.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    A source to pull (repeatable); with none, every source

Options:
      --add <binding>          Apply only this addition, with what it
                               needs, named by its added binding's key
                               (repeatable)
      --apply[=<entry>]        Apply the proposals, all but a breaking one
                               other parts rely on, or the named one:
                               bindings/<key>, schemas/<key> or
                               sources/<key> (repeatable); additions are
                               applied either way
      --prune                  Remove unmatched bindings; needs a complete
                               pull
      --no-reuse               Never bind to an existing operation; leave
                               such items out, as withheld
      --check                  Write nothing; exit 1 when anything is
                               stale, unmatched or in conflict
      --yes                    Run a pull that executes something without
                               asking
      --context <@FILE|->      Context for this run, a JSON object, in
                               place of the stored context
      --dry-run                Write nothing; print the change
  -F, --format <format>        Output format: text (with --dry-run, a
                               unified diff) or json (a report holding the
                               RFC 6902 patch that would apply, or that
                               was applied, and each source's report)
                               [default: text]
  -h, --help                   Print help (see a summary with '-h')

Examples:
  # Pull every source this ob can pull
  ob source pull tasks.obi.json

  # Apply two of the proposals the last pull listed
  ob source pull tasks.obi.json httpApi --apply=bindings/completeTask.http \
      --apply=schemas/Task

  # Remove the bindings the source no longer offers
  ob source pull tasks.obi.json httpApi --prune

  # In CI: fail when the document no longer matches its sources
  ob source pull tasks.obi.json --check

  # In CI: re-add an embedded source from its description, then check
  ob source add - httpApi --kind example.openapi@1 --replace \
      --data '{"fetch":"https://api.example.com/openapi.json"}' \
      < tasks.obi.json | ob source pull - httpApi --check

Exit status:
  0    pulled: additions applied, and the proposals and removals asked
       for, or no change; with --check, nothing is stale, unmatched,
       unassessed or in conflict
  1    with --check: something is stale, unmatched in a complete pull, or
       left out as a conflict
  2    bad arguments, such as an --apply=<entry> that names no proposal;
       a source key that identifies nothing; <obi> is a URL or cannot be
       read; or a source named by <key> could not be read by its kind
  3    refused: the document does not conform or declares a version
       outside the 0.2 line; a named source this ob cannot pull, that
       needs context ob cannot ask for, or whose pull executes and was
       not confirmed; --prune in a pull that is not complete; or a result
       that would break a rule; nothing was written
  4    with no <key>, a source was skipped and nothing failed; with
       --check, nothing fails but an entry is unassessed, or unmatched
       in a pull that is not complete
  See 'ob help exit-codes'."####;

pub(super) fn cmd_source_rename() -> Command {
    leaf(
        "rename",
        "Rename a source and update the bindings that name it",
        PAGE_SOURCE_RENAME,
        "ob source rename [options] <obi> <key> <new-key>",
    )
    .arg(positional(
        "obi",
        "The document to change: a path, or - for standard input",
        true,
        false,
    ))
    .arg(positional("key", "The source's key", true, false))
    .arg(positional("new-key", "Its new key", true, false))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_RENAME: &str = r####"Rename a source and update the bindings that name it

Usage: ob source rename [options] <obi> <key> <new-key>

Change the key of the source <key> to <new-key>, and update every binding
that names it to name the new key. Bindings are the only parts of a
document that name a source. The source is the same entry under a new key,
so context stored for it (ob context set) moves with it, and the summary
says so. Binding keys are names, not references: a hint names each binding
whose key still spells the old key, to change in your editor or with
ob patch.

It refuses a <new-key> that another source already has, or one that does
not match the name grammar (OBI-04).

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing
it. With -F json, the report adds two arrays: renamed (the old key and
the new) and updated (the locations of the bindings it updated);
contextMoved is true when stored context moved with it.

Arguments:
  <obi>        The document to change: a path, or - for standard input
  <key>        The source's key
  <new-key>    Its new key

Options:
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text (with --dry-run, a unified
                           diff) or json (a report holding the RFC 6902
                           patch that would apply, or that was applied)
                           [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Rename a source and the bindings' references to it
  ob source rename tasks.obi.json httpApi restApi

  # Preview the change first
  ob source rename tasks.obi.json httpApi restApi --dry-run

Exit status:
  0    renamed, or no change (<new-key> is already its key)
  2    the arguments are wrong, such as -F json without --dry-run when
       <obi> is -; <obi> is a URL or cannot be read; or no source has
       the key <key>
  3    refused: <new-key> is taken or breaks the name grammar, the
       result would break another rule, or the document declares no
       OpenBindings version, or one outside the 0.2 line; nothing was
       written
  See 'ob help exit-codes'."####;

pub(super) fn cmd_source_remove() -> Command {
    leaf(
        "remove",
        "Remove a source",
        PAGE_SOURCE_REMOVE,
        "ob source remove [options] <obi> <key>",
    )
    .arg(positional(
        "obi",
        "The document to change: a path, or - for standard input",
        true,
        false,
    ))
    .arg(positional("key", "The source's key", true, false))
    .arg(boolean(
        "cascade",
        "Also remove the bindings that name the source",
    ))
    .arg(boolean("dry-run", "Write nothing; print the change"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_REMOVE: &str = r####"Remove a source

Usage: ob source remove [options] <obi> <key>

Remove the source <key>. It refuses while bindings name the source, and
lists them; --cascade removes those bindings too. Operations stay: one
whose last binding is removed is no longer realized in this document.
Context stored for the source (ob context set) is removed with it, and
the summary says so; a dry run removes nothing, and warns about the
context the removal would remove.

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing
it. With -F json, the report adds the array removed (the source's key)
and, with --cascade, the array cascaded (the locations of the bindings
removed with it); contextRemoved is true when stored context went with
the source.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The source's key

Options:
      --cascade            Also remove the bindings that name the source
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text (with --dry-run, a unified
                           diff) or json (a report holding the RFC 6902
                           patch that would apply, or that was applied)
                           [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Refused: the bindings createTask.http, listTasks.http and
  # completeTask.http name httpApi
  ob source remove tasks.obi.json httpApi

  # Preview removing it with those bindings
  ob source remove tasks.obi.json httpApi --cascade --dry-run

Exit status:
  0    removed
  2    the arguments are wrong, such as -F json without --dry-run when
       <obi> is -; <obi> is a URL or cannot be read; or no source has
       the key <key>
  3    refused: bindings name the source and --cascade was not given,
       the result would break another rule, or the document declares no
       OpenBindings version, or one outside the 0.2 line; nothing was
       written
  See 'ob help exit-codes'."####;
