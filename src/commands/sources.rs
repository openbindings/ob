// Generated from the ob surface draft's help pages by gen_ob_surface.py; do not edit by hand.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_source()]
}

pub(super) fn cmd_source() -> Command {
    group(
        "source",
        "Add sources, pull operations and inspect receivers",
        PAGE_SOURCE,
        "ob source <command> [options]",
    )
    .subcommand(cmd_source_add())
    .subcommand(cmd_source_pull())
    .subcommand(cmd_source_receivers())
}
const PAGE_SOURCE: &str = r####"Add sources, pull operations and inspect receivers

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
Changing a source's key, kind or data detaches its stored context.
Editing its description or pull settings keeps that context available
(ob context --help).

What a source's data means, and what the kind consults to read it, is the
kind's definition. ob never interprets it: it shows the kind's schemas,
records what the kind returns, and keeps the data exactly as stored.
ob kind lists the kinds this ob supports, and for which operations:
check (ob source add), pull (ob source pull) and invoke (ob invoke);
ob help interfaces says where those names come from. The
descriptor ob consults for a kind, for its schemas and its check, is the
one of the provider ob would pull the kind with, or, where nothing pulls
it, invoke it with (ob help kind-support).

Commands:
  add       Add a source, as its kind describes it
  pull      Pull what a source offers into the document
  receivers  List webhook and callback methods without invoking them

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
    .arg(repeated("resource").value_name("URI=FILE"))
    .arg(boolean("replace"))
    .arg(boolean("check"))
    .arg(boolean("quiet").short('q'))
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

Add a source under <key>. The kind checks the entry before ob writes it.
Use --from FILE#/sources/KEY to copy another OBI's source.
Its stored context stays with that OBI.
ob source pull then brings in what the source offers.

Use --from when a built-in kind can read the description. For example,
the built-in kinds recognise OpenAPI {editions} descriptions in JSON
or YAML and embed them under the matching kind. For a local description,
supply each referenced file with --resource and give the entry's URI with
--location. Otherwise bundle it first. For a URL, the default is the URL
that served the description after redirects.

Use --kind and --data for other kinds, or answer the prompts at a terminal.
Use --replace to refresh a source and --dry-run to preview the change.
Use --replace --check to test for a change without writing.
With --pull, ob checks and pulls the source in one write.

See 'ob help adding-sources' for source data, context and replacement.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The source's key

Options:
      --kind <kind>            The exact kind; asked at a terminal when
                               omitted
      --data <value>           The source's data, as the kind's schema
                               describes it: JSON, @FILE, or -
      --from <URL|FILE|->      A description, or FILE#/sources/KEY to copy
                               a stored source, in place of --data
      --location <URI>         The location to give the kind for a
                               description read by --from
      --resource <URI=FILE>    Bundle an OpenAPI reference from a named
                               local file (repeatable, with --from FILE
                               and --location). No references are fetched.
      --replace                Replace a source already under <key>
      --check                  With --replace, write nothing; exit 1 if
                               the source would change. Conflicts with
                               --dry-run and --pull
  -q, --quiet                  With --check, print nothing; answer
                               through the exit status
      --keep-context           Keep stored context for the same kind if
                               new data cannot redirect a credential,
                               as with the built-in OpenAPI kinds
      --pull                   Pull what the source offers in the same
                               write
      --prefix <prefix>        With --pull, store the prefix for later pulls
      --yes                    Approve running what the source or binding
                               names, without asking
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

  # In CI: fail when the description would change an embedded source
  # For a local bundle, see ob help adding-sources.
  ob source add tasks.obi.json httpApi \
      --from https://api.example.com/openapi.json --replace --check &&
    ob source pull tasks.obi.json httpApi --check

Exit status:
  0    added, replaced, or already present; with --check, no change
  1    with --check, the source would change
  2    bad arguments (such as an invalid --location), an unreadable
       document or description, or a failed source check
  3    refused, nothing written: the source already exists, the kind
       cannot be used, context or confirmation is needed, or the edit
       cannot be applied to the document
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

With no source key, a plain pull writes additions from every source it can
pull. Use --add for a named addition or --apply=<entry> for one proposal.
Use --apply=<entry> for breaking or unverified output changes.

  stale        the source still offers the entry but would change it
  unmatched    the source no longer offers a match for the entry
  unassessed   the source could not judge the entry

Use --keep=bindings/<key> or --keep=schemas/<key> to keep an adapted entry.
For an entry the source cannot assess, ob records the pull's observation.
The check passes with "kept, not assessed" while that observation matches.
A missing target fails --check and --keep in an exhaustive pull. Both
also fail if the kind reports that every call through a binding is refused.

--check shows what a pull would do without writing. A check can pass when
you bind only part of a source. See 'ob help pulling-sources' for its verdicts.

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    A source to pull (repeatable); with none, every source

Options:
      --prefix <prefix>        Store the prefix for this and later pulls. A
                               plain pull writes every addition. With --add it
                               takes only the ones you name and what they need
      --add <binding>          Apply only this addition, with what it
                               needs, named by its added binding's key
                               (repeatable)
      --keep=<entry>           Keep an adapted or unassessed binding or
                               schema (repeatable)
      --apply[=<entry>]        Apply the proposals, or the named one:
                               bindings/<key>, schemas/<key> or
                               sources/<key> (repeatable)
      --prune                  Remove unmatched bindings after a full read
                               with no unsupported omissions
      --check                  Write nothing; exit 1 when the check fails
  -q, --quiet                  With --check, print nothing; answer
                               through the exit status
      --yes                    Approve running what the source or binding
                               names, without asking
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
  ob source pull tasks.obi.json httpApi --apply=bindings/createTask.httpApi \
      --apply=schemas/Task

  # Remove the bindings the source no longer offers
  ob source pull tasks.obi.json httpApi --prune

  # In CI: fail when the document no longer matches its sources
  ob source pull tasks.obi.json --check

  # In CI: also fail when an embedded source's description has changed
  # For a local bundle, see ob help adding-sources.
  ob source add tasks.obi.json httpApi \
      --from https://api.example.com/openapi.json --replace --check &&
    ob source pull tasks.obi.json httpApi --check

Exit status:
  0    pulled or no change; with --check, the check passed
  1    with --check: a stale entry without a matching record (for a schema,
       only if the source's bindings reach it), a confirmed missing target
       in an exhaustive pull, another unmatched entry in a complete pull,
       a binding through which the kind refuses every call, or a conflict
       over what the source's bindings reach
  2    bad arguments, an unknown source or entry, unreadable input, or
       --keep names an unmatched entry in a partial pull
  3    refused, nothing written: the document cannot be changed, a named
       source cannot be pulled, --keep names a binding whose target is
       confirmed missing in an exhaustive pull or through which the kind
       refuses every call, or pruning needs an exhaustive pull that can read
       every operation an unmatched binding may have moved to
  4    no failure, but a source was skipped, --keep could not establish
       the proposal, or --check found an unassessed entry without a
       passing note or an unmatched entry in an incomplete pull

  For example, OpenAPI can report an unmatched target-absent row for
  POST /notes while another Path Item is unread. For that row --check
  gives exit 4 and --keep gives exit 2.
  See 'ob help exit-codes'."####;

fn cmd_source_receivers() -> Command {
    leaf(
        "receivers",
        "List webhook and callback methods without invoking them",
        PAGE_SOURCE_RECEIVERS,
        "ob source receivers [options] <obi> <key>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("key", true, false))
    .arg(format(&["text", "json"]))
}
const PAGE_SOURCE_RECEIVERS: &str = r####"List webhook and callback methods without invoking them

Usage: ob source receivers [options] <obi> <key>

Show the methods a provider may call, as described by an embedded
OpenAPI 3.x source. The built-in reader uses only the supplied document.
It never fetches a URL, consults delegates or credentials, or edits files.

A webhook names a receiver. A callback also names the operation that
can trigger it. Its address expression is shown as written and never
evaluated. Numbers identify declarations and methods in this report only.
Discovery leaves value contracts and dependency proposals unassessed.
A method listed here may be unavailable for invocation.

A partial report lists the sites that could not be resolved. A complete
empty report means the reader found no receiver methods. Source text,
including callback expressions, can contain sensitive information.

Arguments:
  <obi>    A local document, or - for standard input
  <key>    The source's key

Options:
  -F, --format <format>    text (default) or json
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Inspect receivers without changing the document
  ob source receivers orders.obi.json orders -F json

Exit status:
  0    discovery complete, including an empty result
  2    bad arguments, unreadable file or missing source key
  3    refused, including an unsupported kind or missing description
  4    partial report, or a limit stopped discovery with no report
  130  cancelled
  See 'ob help exit-codes'."####;
