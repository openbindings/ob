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
    .subcommand(cmd_source_add())
    .subcommand(cmd_source_pull())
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
left out. ob show <obi> sources/<key> shows one source. To rename or
remove a source, edit the document, with the bindings that name it, and
run ob validate, which finds a binding left naming a source that is gone.
Context is stored for a source's exact entry, so a source renamed or
changed by hand starts with none (ob context --help).

What a source's data means, and what the kind consults to read it, is the
kind's definition. ob never interprets it: it shows the kind's schemas,
records what the kind returns, and keeps the data exactly as stored.
ob kind lists the kinds this ob supports, and for which operations:
check (ob source add), pull (ob source pull) and invoke (ob invoke);
ob help interfaces says where those names come from. The
descriptor ob consults for a kind, for its schemas and its check, is the
one of the provider ob would pull the kind with, or, where nothing pulls
it, invoke it with (ob kind --help).

Commands:
  add       Add a source, as its kind describes it
  pull      Pull what a source offers into the document

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob source <command> --help' for details."####;

pub(super) fn cmd_source_add() -> Command {
    leaf(
        "add",
        "Add a source, as its kind describes it",
        PAGE_SOURCE_ADD,
        "ob source add [options] <obi> <key>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("key", true, false))
    .arg(text("kind").value_name("kind"))
    .arg(text("data").value_name("value"))
    .arg(text("from").value_name("URL|FILE|-"))
    .arg(text("location").value_name("URI"))
    .arg(boolean("replace"))
    .arg(boolean("keep-context"))
    .arg(boolean("pull"))
    .arg(text("prefix").value_name("prefix"))
    .arg(boolean("yes"))
    .arg(text("context").value_name("@FILE|-"))
    .arg(boolean("dry-run"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_ADD: &str = r####"Add a source, as its kind describes it

Usage: ob source add [options] <obi> <key>

Add a source under <key>, in the form its kind describes: ob fills the
kind's source-data schema from --data, or at a terminal from your
answers, has the kind check the entry, and writes the entry the kind
returns. ob source pull then brings in what the source offers.

ob asks the kind for its source-data schema (what ob kind <kind> shows)
and fills it: from --data, or at a terminal from what you enter for the
schema's titled branches and members. It then has the kind check the
entry and return the one the kind stands behind, completed as the kind
defines (a description fetched and embedded, a server's name read, a
default filled), and writes that. What the data means is the kind's; ob
records what the kind returns, and warns when its data fails the kind's
own schema.

--kind names the kind, and a name close to a supported kind, such as
openapi, gets a did-you-mean; without it, at a terminal, ob lists the
kinds it supports for check and asks, and Enter takes the only one.
--data gives the data as the schema describes it: JSON, @FILE, or - for
standard input; --data null is the JSON value null. Without --data, at a
terminal, ob prompts from the schema, where a JSON value may be given as
@FILE. Without a terminal, give --kind and, if its sources carry data,
--data. A kind with no source-data schema takes no --data. ob records the
description the kind's check derives, if any. Write a description of
your own in your editor.

--from adds an OpenAPI description, JSON or YAML, from a URL, a file or
standard input, under the built-in kind its openapi version selects,
local.openapi-3.0.r3 or local.openapi-3.1.r3 (a --kind must agree; Swagger
2.0 and OpenAPI 3.2 are refused). ob reads a URL with no credentials and
takes only a complete 200 response; for a description behind sign-in,
fetch it with a tool that can sign in and give it as --from -. The data
is the description's JSON value and its location: the URL that served it,
after redirects, or --location for a file or standard input. ob warns of
a location with a query, which the document stores; of an operation whose
servers are all relative in a source with no location, where calls ask
for a base URL; and of files its Path Items come from, whose operations
cannot be called. A description --from reads, JSON or YAML, is held to the
limits of a document (ob help documents): 32 MiB and 1,000,000 values.

A kind's check may need context, such as a token to read a description
behind sign-in. Stored context belongs to one exact source entry, its
key, kind and data (ob context --help), so the check gets what is stored
only for the entry it checks: with --replace, only when the kind and
data are unchanged, and never the old entry's context for a changed one.
Otherwise --context gives it for this attempt, or ob asks at a terminal
and offers to store the answer against the exact entry it writes;
without a terminal it stops (exit 3) with a hint to give it with
--context @FILE. A check through a delegate gets neither: the delegate
acquires its own context (ob delegate --help). Before a check that runs
something, such as starting a server to read it, ob says what the kind's
check does and asks; --yes answers for a script.

A source already under <key> is replaced only when you confirm at a
terminal or give --replace; one identical to what the kind writes, but
for a description ob keeps, is no change, with or without --replace. A
replaced source keeps a description you wrote. ob cannot tell one the kind
derived from earlier data, such as an older version a URL served, from
yours, so one that differs from what the kind derives now is kept with a
warning naming both: remove it in your editor and add again to take the
kind's. Replacing a source is how a document takes a newer API
description: ob reads nothing behind an embedded document on its own, so
bringing a new version in is your act, and ob source pull then pulls what
it offers. Context stored for the source belongs to its exact entry, so a
newer API description, which is new data, removes it, and the summary says
so; whoever calls through the source acquires it again. For a built-in
OpenAPI kind, which sends a credential only to its origin, ob asks at a
terminal whether to keep it instead; --keep-context says yes in a script.

The form of the data decides what ob source pull --check compares the
bindings with. The built-in OpenAPI kinds hold the description in the
source, with the URL it came from as its location when ob knows it, so
--check compares with that copy, and a job that checks such a source
against the API re-adds it with --dry-run, which says whether the source
would change (ob source pull --help). ob kind <kind> lists the kind's forms.

The document gains one source and no operations or bindings; ob source
pull adds those, and a hint gives that command. Add needs this ob to
support the kind for check, built in or through a delegate: the descriptor
ob consults for the kind (ob kind <kind>) must support it; ob kind lists
what each kind supports. A kind this ob supports only otherwise, such as
for invoke, or for nothing, is refused, and the hint says to write the
entry in your editor, unchecked (ob validate --kinds checks the data of a
kind ob can ask about, and gives another no verdict); a kind's name close
to one this ob supports keeps its did-you-mean. The kinds built into
this ob, local.openapi-3.1.r3 and local.openapi-3.0.r3, are previews
under private names: how their operations take input, report error
responses and use credentials may change, and a changed kind takes a
new name.

--pull runs ob source pull's plain pull of the source in the same write,
once its check passes: additions are written, conflicts left out and
reported, and proposals listed for ob source pull --apply. A refused pull
writes nothing, not even the source, and a kind this ob cannot pull
refuses --pull before anything runs. --dry-run shows both changes in one
diff, --context and --yes serve both steps, and -F json adds the pull's
report as pull.

Like every command that changes a document, it changes <obi> in place, or
filters - to standard output, keeps the bytes it does not change, refuses
a result that breaks a rule the document met, and warns about an example
it makes fail (see 'ob help documents'). --dry-run runs the check and
prints the change instead of writing it, with its summary (would replace
source httpApi), and removes no stored context: it warns about the context
the change would remove. With -F json, the report adds the array added
(the source's key), or replaced when a source was replaced, and locations
(where the entry is); contextRemoved is true when stored context went with
the replaced entry, or, with --dry-run, would go, and contextKept when it
was kept for the new entry, or would be.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The source's key

Options:
      --kind <kind>            The exact kind; asked at a terminal when
                               omitted
      --data <value>           The source's data, as the kind's schema
                               describes it: JSON, @FILE, or -
      --from <URL|FILE|->      An OpenAPI description to add, JSON or
                               YAML, in place of --data
      --location <URI>         Where the description --from reads from a
                               file or - is served: its base URL
      --replace                Replace a source already under <key>
      --keep-context           Keep the context stored for a replaced
                               source of the same kind, without asking
      --pull                   Pull what the source offers in the same
                               write
      --prefix <prefix>        With --pull, store the prefix for later pulls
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

  # In a script: an OpenAPI description published at a URL
  ob source add tasks.obi.json httpApi \
      --from https://api.example.com/openapi.yaml

  # A description in your repository, with the URL it is served from
  ob source add tasks.obi.json httpApi --from openapi.yaml \
      --location https://api.example.com/openapi.yaml

  # Behind sign-in: fetch it with a tool that can sign in
  curl -fsSL -H "Authorization: Bearer $TOKEN" \
      https://internal.example.com/openapi.json |
    ob source add tasks.obi.json httpApi --from - \
      --location https://internal.example.com/openapi.json

  # Take a newer description and the operations it adds in one write
  ob source add tasks.obi.json httpApi \
      --from https://api.example.com/openapi.yaml --replace --pull

Exit status:
  0    the source was added or replaced, or an identical one was there
  2    bad arguments, such as a missing --kind or required --data without
       a terminal, or data the kind does not take. <obi> is a URL or
       cannot be read, --from cannot be read as an OpenAPI description,
       or the kind's check failed, saying what is wrong
  3    refused: <key> names a different source and --replace was not
       given, this ob supports no such kind, or none for the edition of
       the description --from reads, or cannot run its check,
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
    .arg(positional("obi", true, false))
    .arg(positional("key", false, true))
    .arg(text("prefix").value_name("prefix"))
    .arg(repeated("add").value_name("binding"))
    .arg(boolean("yes"))
    .arg(optional_value("apply", "entry"))
    .arg(repeated("keep").value_name("entry").require_equals(true))
    .arg(boolean("prune"))
    .arg(boolean("check"))
    .arg(boolean("quiet").short('q'))
    .arg(text("context").value_name("@FILE|-"))
    .arg(boolean("dry-run"))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_PULL: &str = r####"Pull what a source offers into the document

Usage: ob source pull [options] <obi> [<key>...]

A plain pull adds the new operations each named source offers, the schemas
they need and the bindings naming the source. Changes wait as proposals for
--apply, and bindings the source no longer offers for --prune.

Pull reads a source as the document holds it: an embedded description from
the document, a referenced one from where its kind says, and nothing else
(ob kind <kind> shows what a kind consults). A source named by <key> is
pulled or refused, and a refusal ends the run; with no <key>, one this ob
cannot pull is skipped, with why and its code, and the run exits 4 unless
something failed.

What pull writes, and what it leaves to you:

  - Additions: new operations, schemas and bindings, under keys new to the
    document, so nothing is overwritten. An offered operation whose key or an
    alias identifies an operation the document has, by its key or an alias,
    is bound to that operation when their input and output schemas are equal
    (reused); otherwise it is left out as a conflict: its row names the entry
    it meets and which schemas differ, and a hint the remedy: the proposal
    that writes that entry, after which the run pulls again and reports the
    binding or the next conflict; or, in your editor, schemas made equal, or
    another key for an operation that is not the source's. --add applies only
    the addition it names, by its added binding's key, with or without
    bindings/ (createTask.http), with the operation and schemas it needs, and
    lists the rest as what a pull would add; it takes one <key>. With
    --apply=<entry> or --prune, additions wait unless --add names them or an
    applied proposal needs them. Once --apply settles a conflict, a second
    run can name its binding with --add. A schema the source offers only for
    a proposal comes with it, and an addition that no added binding or
    proposal needs is not written, with a warning.
  - Proposals: a binding the source still offers but would now write
    differently (stale), a schema it offers that the document holds
    differently, or, for a kind that may refresh its own source data, the
    source entry. A proposal carries only what the kind owns (binding data,
    an operation's input or output, a schema, source data), never your
    description, preference or idempotent claim, and the kind's judgment:
    breaking (a caller that satisfied the old input or relied on the old
    output may fail), dangerous (a caller may fail depending on how it was
    written, or the kind cannot classify the change) or non-breaking.
    --apply=<entry> applies the named one. --apply leaves kept bindings and
    source entries whatever their class, and proposals on an operation others
    rely on that are breaking or dangerous, remove its input or output, or
    that ob compat's profile finds incompatible with the operation as it is.
    Others rely on it, as its row says (affected, in JSON), when other
    bindings realize it, dependencies consume it, an alias names it, or no
    binding through this source realizes it. Only --apply=<entry> applies
    these, alone or beside --apply, and warns of a shared operation's.
    An applied schema keeps your annotations (title, description, examples and
    the rest ob compat ignores) wherever it has a place for them, and warns of
    each it has no place for unless it carries the same itself, and of each
    schema left with no references. A proposal another source of the same run
    disputes is contested and not applied; a pull of one source with
    --apply=<entry> chooses, leaving the other stale. For OpenAPI sources,
    pull follows a renamed schema when the document's references identify it.
    An <entry> that is current is no change.
  - Removals: a binding that nothing the source offers corresponds to any
    more (unmatched) is listed and left; --prune removes it. ob never removes
    an operation; when one has no bindings left, the hint says so, for you to
    remove in your editor if it is gone. An entry the kind could not judge
    (unassessed) is listed with its reason and left as it is, with no
    proposal and no second binding beside it.

--prune needs a complete pull: the kind read the whole source (exhaustive),
left nothing out as unsupported and judged every existing entry; otherwise
the pull is refused (exit 3), naming what was missing.

The report goes to standard error, or with --check, whose result it is, to
standard output: a line per source (its kind, whether it was read in full,
exhaustive, and if not, why, and the delegate that pulled it, if one did), a
row per entry, and one closing line, such as no change; 1 conflict left out,
or added 1 operation; applied 2 proposals (1 breaking, 1 dangerous); 3
omitted. A proposal's row says in one line what changed, then the kind's
judgment and, when ob compat's profile finds the operation as proposed
incompatible with the operation as it is, that verdict too: (proposal,
breaking; compat: incompatible with the current getPet); its applied row
keeps both. The report lists what the source offers that pull left out
(omitted), with the reason: a conflict, in its row, or, in a warning after
the closing line, a rule of the kind, invalid in the source, or not supported
by this ob. Pulling again changes nothing. Data a pull writes that its kind's
own schema rejects gets a warning, not a refusal.

--check writes nothing and -q prints nothing. It fails on stale entries without a
matching record, unmatched entries in a complete pull or conflicts over what the
source's bindings reach. Additions alone pass. --keep records the source's
proposal for a hand-adapted binding. An OpenAPI binding passes with a note if
only members the kind cannot judge differ. Other unassessed entries and unmatched
entries in an incomplete pull give no verdict unless something fails. --check
compares the bindings with the source data the document holds: for an embedded
source, that copy. It compares operations, schemas and binding data, not the rest
of a source's data, such as a server or a security scheme; re-adding the source
with --dry-run says whether a newer description changes it, as the last example
checks (ob source add --help compares a kind's forms). --dry-run writes nothing
and prints the unified diff, its rows and closing line saying would.

A kind may need context to read a source, such as a token: built-in support
gets what is stored for the source's exact entry, or --context in its place,
never merged; a delegate gets neither (ob context --help). At a terminal ob
asks, and otherwise it stops (exit 3) and gives the ob context set command.
A pull that runs something the source's data names, such as a server, is
confirmed first, with what ob kind <kind> says; --yes answers for a script.

Pull refuses a document that is non-conformant or undetermined (exit 3), and
never writes a result that violates a rule. Like every command that changes
a document, it changes <obi> in place, or filters - to standard output (see
'ob help documents'). With -F json, the report holds the patch applied and,
per source, the kind's report exactly as returned (added, existing, omitted,
exhaustive, limitation) and ob's members: provider (built-in or a delegate's ID),
appliedProposals, appliedAdditions, pruned, affected, contested, compatibility,
differs, kept, passedUnassessed, reportAfterApply (the pull after --apply),
droppedAnnotations and skipped, with its code; --check has no change or patch.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    A source to pull (repeatable); with none, every source

Options:
      --prefix <prefix>        Store the key prefix for this and later pulls
      --add <binding>          Apply only this addition, with what it
                               needs, named by its added binding's key
                               (repeatable)
      --keep=<entry>           Keep a binding as adapted (repeatable)
      --apply[=<entry>]        Apply the proposals, or the named one:
                               bindings/<key>, schemas/<key> or
                               sources/<key> (repeatable)
      --prune                  Remove unmatched bindings; needs a complete
                               pull
      --check                  Write nothing; exit 1 when the check fails
  -q, --quiet                  With --check, print nothing; answer
                               through the exit status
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
  # Apply two of the proposals the last pull listed
  ob source pull tasks.obi.json httpApi --apply=bindings/completeTask.http \
      --apply=schemas/Task

  # Remove the bindings the source no longer offers
  ob source pull tasks.obi.json httpApi --prune

  # In CI: fail when the document no longer matches its sources
  ob source pull tasks.obi.json --check

  # In CI: also fail when an embedded source's description has changed
  ob source add tasks.obi.json httpApi \
      --from https://api.example.com/openapi.json --replace --dry-run \
      -F json | jq -e '.change == "no-change"' > /dev/null &&
    ob source pull tasks.obi.json httpApi --check

Exit status:
  0    pulled: the selected changes were applied, or no change;
       with --check, the check passed
  1    with --check: stale without a matching record, unmatched in a complete
       pull, or a conflict over what the source's bindings reach
  2    bad arguments, such as an --apply=<entry> that names nothing the
       source offers; a source key that identifies nothing; <obi> is a URL
       or cannot be read; or a source named by <key> could not be read
  3    refused: the document does not conform or declares a version
       outside the 0.2 line; a named source this ob cannot pull, that
       needs context ob cannot ask for, or whose pull executes and was
       not confirmed; --prune in a pull that is not complete; or a result
       that would break a rule; nothing was written
  4    with no <key>, a source was skipped and nothing failed; with
       --check, nothing fails but an unassessed entry lacks a passing note
       or an incomplete pull finds an unmatched entry
  See 'ob help exit-codes'."####;
