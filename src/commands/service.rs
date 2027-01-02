// Help pages and arguments, edited by hand; docs/rust-command-surface.md says how.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_invoke(), cmd_context(), cmd_kind(), cmd_delegate()]
}

pub(super) fn cmd_invoke() -> Command {
    leaf(
        "invoke",
        "Call an operation",
        PAGE_INVOKE,
        "ob invoke [options] <obi> <operation>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("operation", false, false))
    .arg(
        repeated("input")
            .value_name("value")
            .allow_hyphen_values(true),
    )
    .arg(repeated("binding").value_name("key"))
    .arg(text("context").value_name("@FILE|-"))
    .arg(boolean("yes"))
    .arg(boolean("no-input"))
    .arg(format(&["text", "json"]))
    .arg(boolean("frames"))
    .arg(boolean("preflight"))
    .arg(duration("timeout").allow_hyphen_values(true))
}
const PAGE_INVOKE: &str = r####"Call an operation

Usage: ob invoke [options] <obi> <operation>

Call an operation, named by its key or one of its aliases, through one of
its bindings. ob sends the --input values and prints output as one line of
JSON per value. With --preflight, ob asks what the binding expects to need
without calling the operation. Given no operation, or a name close to none
of its operations, ob lists them, marking any with no binding; past 20 it
says how many and how to list them.

Use --input for inline JSON, @FILE for a file of values, or - for
standard input. With no --input, ob sends no input value. Where the data
of the binding is the answer, ob does not open --input, so a wrong file
name does not stop the call. ob invoke does not check values against
operation schemas. Use ob validate --operation with --input or --output
to check values explicitly.

The first word can also be the document: ob tasks.obi.json list-tasks --status
open is the same call, with options for members of the input. An address
works too ('ob help commands').

If several bindings can carry the call, choose one with --binding.
Preflight shows what the binding knows it will ask for. Use
ob context set to store it or --context @FILE for this call.
Browser sign-in needs an HTTPS or loopback HTTP authorization URL or, if
none is supplied, a usable metadata URL under the same rule. When ob asks
for a token directly, it names the token endpoint if the kind gives one.

With -F json, a failure or a reported success note ends standard error with
one JSON object. A kind's note and facts appear in its diagnostic block.
See 'ob help output' for the report fields.
Output values, frames and preflight answers stay on standard output.

See 'ob help invoking' for checks, binding choice, limits and errors.

Arguments:
  <obi>          The document: a path, - for standard input, or a URL
                 (ob help documents)
  <operation>    The operation's key or one of its aliases; without it, ob
                 lists the document's operations

Options:
      --input <value>         A value to send: JSON, @FILE, or - for
                              standard input (repeatable, in order)
      --binding <key>         Use this binding, or the operation's binding
                              through this source; repeat for an ordered
                              list, read before the call (not failover)
      --context <@FILE|->     Context for this call, a JSON object, in
                              place of the stored context
      --yes                   Approve running what the source or binding
                              names, without asking. It answers no other
                              question. From an address nothing runs,
                              also with this
      --no-input              Ask nothing, even at a terminal
  -F, --format <format>       Failure or note report: text (default) or json
      --frames                Print every frame of the call
      --preflight             Print the binding's challenge and any program
                              the call would run, acquire what is missing
                              at a terminal, call nothing. A later call
                              reads a URL again
      --timeout <duration>    A deadline for the call, such as 30s. Without
                              it, a service that began to answer and then
                              hangs keeps the call open
  -h, --help                  Print help (see a summary with '-h')

Examples:
  # Get a task by its ID through the binding to one source
  ob invoke tasks.obi.json getTask --binding httpApi --input '{"id":"t_1"}'

  # Call the operation a service publishes, by an alias, with a deadline
  ob invoke https://api.example.com acme.tasks.listTasks --timeout 30s

  # See what the binding expects to need, then call with a context file
  ob invoke tasks.obi.json listTasks --preflight
  ob invoke tasks.obi.json listTasks --context @ci-context.json

Exit status:
  0    completed, or preflight found no known unmet requirement
  1    call failed, and the error says if it may have taken effect,
       or no document is published at the origin given
  2    the call was not sent, or the program not run: bad arguments,
       an unreadable document or input, no usable binding,
       a service the binding could not reach, or a call that ended
       before that
  3    refused: the document failed a check, a
       binding choice or approval is needed, or the binding refused
       the call or needs context
  4    with --preflight, the binding could not answer
  129  cancelled by SIGHUP (Unix)
  130  cancelled (Ctrl-C)
  131  cancelled by SIGQUIT (Unix)
  143  cancelled by SIGTERM (Unix)
  See 'ob help exit-codes'."####;

pub(super) fn cmd_context() -> Command {
    group(
        "context",
        "Store what calls need beyond their input",
        PAGE_CONTEXT,
        "ob context <command> [options]",
    )
    .subcommand(cmd_context_set())
    .subcommand(cmd_context_list())
    .subcommand(cmd_context_remove())
}
const PAGE_CONTEXT: &str = r####"Store what calls need beyond their input

Usage: ob context <command> [options]

Context helps a binding reach a service. Examples include credentials,
approvals and configuration. A kind describes missing context in a
CONTEXT_REQUIRED challenge with a message and a JSON Schema. ob obtains
the values for the call and never writes them into the interface.
The operation input describes what to do. Context is what the binding
needs to do it.

To switch accounts in a POSIX shell, run export OB_PROFILE=work. Check
what ob remembers with ob context list. With OB_PROFILE unset or set
to default, ob uses your default profile. A new profile starts empty.
Use 1 to 32 lowercase ASCII letters, digits or hyphens, starting with
a letter. Older versions of ob may ignore OB_PROFILE and use your
default context. A setting for one command ends with that command.
Keep the same OB_PROFILE and OB_CONFIG_DIR for follow-up commands.

Profiles share files, shortcuts, provider registrations and client IDs.
Anyone running ob as you can select any of your profiles. Source edits
can make records stale in any profile. ob changes only the selected profile.

To preview clearing context, use the source key from ob context list.
For example, if the key is httpApi, run
  ob context remove tasks.obi.json httpApi --dry-run
Omit --dry-run to remove it. This leaves other profiles alone and does
not sign you out at the service.

At a terminal, ob invoke asks for missing values. For oauth2 it offers
browser sign-in using an HTTPS or loopback HTTP authorization or metadata
URL, showing the known hosts. If unavailable, ob explains why and asks
for a token directly. See ob help openapi for sign-in and login choices.

ob offers to store an answer once used, or immediately for --preflight.
A later challenge can replace that answer. A choice can apply to one
operation or every operation of the API. A script can use ob context set
with --operation or --all-operations. Operation choices take precedence.
If a choice no longer applies, ob asks or stops without substituting one.
The kind decides when a login choice is needed. OpenAPI can use the only
usable login when its credentials are available. If rejected, ob
asks again at a terminal when it can request just those credentials.
Otherwise it returns the challenge with the commands to supply them.

An answer you decline to store serves this run alone. The same goes for
values from --context @FILE or --context - on ob invoke, ob source add
and ob source pull. They replace stored context for that run. ob never
merges the two. If ob cannot separate a new answer from temporary values,
it keeps that answer temporary too. It can still offer to store an
independent answer.

Without a terminal, ob invoke stops for missing context (exit 3). It
gives the ob context set command, or --context for one call, and the
ob invoke --preflight command that prints the schema if that would give
the same challenge. A preflight challenge does not consider the input.

ob stores context per absolute path or URL and exact source entry (key,
kind and data, with absent data distinct from null). A document read from
standard input has no stored context. Listings and commands include a
URL's query, so keep secrets out of it. Checks and pulls use the source
object. ob context list marks stale records and shows how to remove them.

If one stale record matches a source under another path, ob invoke can
offer to move it, including choices, when first asked for context at a
terminal. A copy whose original still has that entry gets no such offer.
This applies to files only.

ob source add --replace keeps the record for unchanged kind and data.
Otherwise it removes it unless --keep-context or a yes at a terminal
keeps what can still be used without changing kind or redirecting a
credential. See ob help adding-sources. ob source pull --apply drops a
record when it changes the source entry.

ob uses the macOS Keychain or Linux Secret Service where available.
Otherwise ob uses private files in its per-user config directory. By
default Windows encrypts each file. The store and files must be yours
alone (directory mode 0700, file mode 0600 and no access list, or a
Windows access list for you alone). ob checks no directory above the
store. OB_CONFIG_DIR selects another directory for all per-user state,
including provider registrations and client IDs. There ob stores context
as plain files. See ob help documents.

Built-in providers can use stored context or --context. A registered
provider gets neither. It acquires its own context and cannot ask for
it through a built-in HTTP binding. In CI configure the registered
provider separately. See ob help delegation.

Commands:
  set       Store the context for a source
  list      List the sources that have stored context
  remove    Remove the context stored for a source

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob context <command> --help' for details."####;

pub(super) fn cmd_context_set() -> Command {
    leaf(
        "set",
        "Store the context for a source",
        PAGE_CONTEXT_SET,
        "ob context set [options] <obi> <source> <value>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("source", true, false))
    .arg(positional("value", true, false))
    .arg(text("operation").value_name("name"))
    .arg(boolean("all-operations"))
    .arg(boolean("dry-run"))
}
const PAGE_CONTEXT_SET: &str = r####"Store the context for a source

Usage: ob context set [options] <obi> <source> <value>

Store the context object for one source of a document: the JSON object a
challenge's schema described, read from <value>: - for standard input,
or @FILE. Secrets never go on the command line, where shell history
keeps them, so inline JSON is refused (exit 2). At a terminal, give -
and ob reads until the input ends. An identical object gives "no change".
Otherwise, ob replaces the object and names members added, replaced, kept
and removed, as ob invoke does. The choices stored for the source's
operations stay: they are no member of the object, and ob context remove
removes them with it. The summary counts a removed top-level member once.
It uses JSON Pointers for nested removals within a member that stays, and
counts OpenAPI credentials by origin and scheme. --dry-run stores nothing.

ob gives the source object to the kind when it checks or pulls the source.
On rejection, ob asks again at a terminal if it can ask for those
credentials alone, or returns the challenge. An unoffered choice made for
a call or operation is replaced by no other: ob asks, or returns the challenge.
One for the whole source can give way, with a warning, if no login is needed.

The last challenge's schema names the members to supply. ob invoke --preflight
prints it, ob source add and ob source pull print it when they stop for want of
context, and ob invoke, when it stops, gives the --preflight command if that
gives the same challenge, and names what the stored object lacks. ob does not
check the object against that schema here: the kind consumes it on the next
attempt and challenges again if something is missing.

With --operation, the object holds the choices for one operation of
<source>, named by its key or an alias: the members its kind elects per
call, security and server for the built-in OpenAPI kinds. It replaces the
choices stored for that operation alone, which win there over the source
object's. With --all-operations, the same choices go into the source
object in place of the ones there, and its other members, credentials
included, stay. A choice stored for one operation still wins there, and
the summary names that operation. With either, any other member, such as
a credential, is refused (exit 2), as are an empty object, a name that
identifies no operation, an operation with no binding to <source>, and a
kind that names no such choice.

The Secret Service on Linux holds a record, the source's object and every
operation's choices together, to 8,192 bytes: storing more is refused (exit
2) and leaves the record as it was. ob context remove --operation makes
room, and OB_CONFIG_DIR keeps files instead (ob context --help).

The document is identified by its path, made absolute, or by its URL. ob
reads it for the source's entry, its kind and its data, stores the object
against that exact entry, and never changes the document. When the document
cannot be read, or has no source <source>, ob stores nothing and exits 2.
For a missing key, ob names the closest source, or lists the document's
sources and suggests the command that adds the missing source. A source
not yet in the document takes its context from ob source add <obi> <key>
--context @FILE, for the kind's check.

Arguments:
  <obi>       The document: a path or a URL
  <source>    The source's key in the document
  <value>     The context object: - for standard input, or @FILE

Options:
      --operation <name>    Store the choices for this operation alone
      --all-operations      Store the choices for every operation of the
                            source, keeping its credentials
      --dry-run             Print the replacement summary without storing
  -h, --help                Print help (see a summary with '-h')

Examples:
  # Supply a bearer token for a built-in OpenAPI kind at https://api.example.com
  # using its bearerAuth scheme. See 'ob help openapi'.
  jq -n '{security:["bearerAuth"], credentials:{"https://api.example.com":
    {bearerAuth:(env.TASKS_TOKEN // error("TASKS_TOKEN is not set"))}}}' \
      | ob context set tasks.obi.json httpApi -

  # From a file a CI job provides
  ob context set tasks.obi.json httpApi @ci-context.json

  # Choose a server that listTasks lists in its OpenAPI description
  echo '{"server":{"url":"https://eu.api.example.com","variables":{}}}' \
      | ob context set tasks.obi.json httpApi --operation listTasks -

  # Use bearerAuth, whose token is stored, for every operation
  echo '{"security":["bearerAuth"]}' \
      | ob context set tasks.obi.json httpApi --all-operations -

Exit status:
  0    stored, or no change
  1    no OBI is published at the origin given as <obi>; nothing was
       stored
  2    bad arguments, such as inline JSON as <value>, a file that does not
       exist, or input that is not a JSON object; <obi> cannot be read, or
       has no source <source>; with --operation, a name that identifies no
       operation bound to <source>; with --operation or --all-operations,
       an object with other members than its kind's choices; a record over
       8,192 bytes in the Secret Service on Linux; a session in which Windows
       does not encrypt or decrypt the record; nothing was stored
  3    refused: <obi> declares a version outside the 0.2 line, or
       --operation names several operations (OBI-05); nothing was stored
  See 'ob help exit-codes'."####;

pub(super) fn cmd_context_list() -> Command {
    leaf(
        "list",
        "List the sources that have stored context",
        PAGE_CONTEXT_LIST,
        "ob context list [options] [<obi> [<source>]]",
    )
    .arg(positional("obi", false, false))
    .arg(positional("source", false, false).requires("obi"))
    .arg(format(&["text", "json"]))
}
const PAGE_CONTEXT_LIST: &str = r####"List the sources that have stored context

Usage: ob context list [options] [<obi> [<source>]]

List the documents and sources with stored context. Give a document to
list its sources, or a document and source to list one record. Each row
names the members of the source context and of each operation's choices.
When the record matches its source entry, the kind can show the public
values of choices it declares. All other values are masked. A record
whose kind ob cannot identify shows only member names at every depth.

A path under the current directory is shown relative to it. Other paths
and URLs are absolute. -F json prints contexts, each with document (the
absolute path or URL), source and context. Masked objects keep their
member names, but a URL in one is shown without its userinfo and the
values of its query. Other masked values, including arrays, appear as
{"masked":true}. The choices object, when present, lists each operation's
context the same way.

STALE is yes when the document or source is gone or the source's kind or
data changed. It is no when the record still matches, and not checked for a
URL or a document ob cannot read. If only choices are stale, it names their
operations, which are gone (staleChoices in JSON). A hint shows how to
remove a stale record or preview its removal. Keep OB_PROFILE and
OB_CONFIG_DIR the same when following a hint. With -F json, stale is true or
false, or absent when not checked. A record with no members shows - for them.
A warning names any record ob cannot read and says what to do about it.
ob lists the others.

Given a document, or a document and a source, for which nothing is stored,
ob reads the document: one it cannot read, or a source key it does not
have, is an error (exit 2), and the key gets the close key or the list, as
ob context set gives them.

Arguments:
  <obi>       Only this document: a path or a URL
  <source>    Only this source's record

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every stored context, with credentials masked
  ob context list

  # Which members are stored for one source
  ob context list tasks.obi.json httpApi

  # Each document and source with stored context, for a script
  ob context list -F json | jq -r '.contexts[] | "\(.document) \(.source)"'

Exit status:
  0    listed, including when nothing is stored
  1    nothing is stored, and no OBI is published at the origin given as
       <obi>
  2    bad arguments; or nothing is stored, and <obi> cannot be read or
       has no source <source>
  3    refused: nothing is stored, and <obi> declares a version outside
       the 0.2 line
  See 'ob help exit-codes'."####;

pub(super) fn cmd_context_remove() -> Command {
    leaf(
        "remove",
        "Remove the context stored for a source",
        PAGE_CONTEXT_REMOVE,
        "ob context remove [options] <obi> <source>",
    )
    .arg(positional("obi", true, false))
    .arg(positional("source", true, false))
    .arg(text("operation").value_name("name"))
    .arg(boolean("dry-run"))
}
const PAGE_CONTEXT_REMOVE: &str = r####"Remove the context stored for a source

Usage: ob context remove [options] <obi> <source>

Remove the context object stored for one source of a document, with the
choices stored for its operations. To change a member, store the whole
object again with ob context set. A stored record is removed whatever the
document now holds, so a record ob context list marks stale is removed the
same way. Removing the record also deletes any renewal token kept with it.
A call that still waits for an answer or for its input no longer uses it.

To clear a document's context, run ob context list <obi> and remove each
source you choose. Use --dry-run first to see what ob would remove without
deleting anything. Another call can change the record between commands.
Keep the same OB_PROFILE and OB_CONFIG_DIR for all three commands.
Only the selected profile is affected. Removing local context does
not revoke access at the service.

When nothing is stored, ob reads the document. For a source it has, the
record is already absent: ob says so and exits 0, so a script that removes
what it stored can run twice. A document ob cannot read, or a source key
it does not have, is an error (exit 2), and the key gets the close key or
the list, as ob context set gives them.

With --operation, ob removes only the choices stored for that operation,
named by its key or an alias, and keeps the rest of the record; a record
left with nothing in it goes. When none are stored for it, ob reads the
document as above, and a name that identifies no operation bound to
<source> is an error (exit 2).

Arguments:
  <obi>       The document: a path or a URL, as ob context list shows it
  <source>    The source's key in the document

Options:
      --operation <name>    Remove only the choices stored for this
                            operation, by key or alias
      --dry-run             Preview the removal without deleting anything
  -h, --help                Print help (see a summary with '-h')

Examples:
  # List the sources, preview one removal, then remove that source's context
  ob context list tasks.obi.json
  ob context remove tasks.obi.json httpApi --dry-run
  ob context remove tasks.obi.json httpApi

  # Remove the choices stored for one operation
  ob context remove tasks.obi.json httpApi --operation listTasks

Exit status:
  0    removed, previewed, or already absent
  1    nothing is stored, and no OBI is published at the origin given as
       <obi>
  2    bad arguments; or nothing is stored, and <obi> cannot be read or
       has no source <source>, or --operation names no operation bound to
       <source>, or ob cannot preview the record
  3    refused: nothing is stored, and <obi> declares a version outside
       the 0.2 line, or --operation names several operations (OBI-05)
  See 'ob help exit-codes'."####;

pub(super) fn cmd_kind() -> Command {
    leaf(
        "kind",
        "See which kinds this ob supports, or describe one",
        PAGE_KIND,
        "ob kind [options] [<kind>]",
    )
    .arg(positional("kind", false, false))
    .arg(format(&["text", "json"]))
}
const PAGE_KIND: &str = r####"See which kinds this ob supports, or describe one

Usage: ob kind [options] [<kind>]

With no kind, list the kinds this ob supports and the operations it
supports each for. Given a kind, describe it: what it reads, what its
check, its pull and a call under it do, the schemas of its data, and the
provider ob would use for each job.

A source's kind names how to read its data and the data in its bindings.
Names match exactly, including case. A kind may support checking,
pulling or calling independently.

The built-in previews call HTTP APIs described in OpenAPI {editions},
command-line tools described in Usage 7.7, and MCP servers. One more
makes an operation out of others of the same document, for ob invoke alone.
JSON Literal answers with its binding data. JSONata evaluates an expression.
Registered providers can support other kinds.

See 'ob help kind-support' for providers, kind descriptions and reports.

Arguments:
  <kind>    An exact kind, such as local.openapi-3.1.r4; without one, ob
            lists the kinds it supports

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every kind this ob supports, and for what
  ob kind

  # A built-in kind (a preview): what it reads, does and stores
  ob kind local.openapi-3.1.r4

  # Its source-data schema, which ob source add prompts from
  ob kind local.openapi-3.1.r4 -F json | jq .sourceData

  # The kinds ob can invoke, for a script
  ob kind -F json | jq -r \
      --arg op openbindings.binding-invoker.invokeBinding \
      '.kinds[] | select(.supports | index($op)).kind'

Exit status:
  0    listed, including when no kind is supported; or described
  1    nothing supports the kind given
  2    bad arguments
  4    no verdict: nothing that could be asked supports the kind, and a
       registered provider could not be asked
  See 'ob help exit-codes'."####;

pub(super) fn cmd_delegate() -> Command {
    group(
        "provider",
        "Let other tools do jobs for ob",
        PAGE_DELEGATE,
        "ob provider <command> [options]",
    )
    .subcommand(cmd_delegate_add())
    .subcommand(cmd_delegate_list())
    .subcommand(cmd_delegate_remove())
}
const PAGE_DELEGATE: &str = r####"Let other tools do jobs for ob

Usage: ob provider <command> [options]

A provider can be built in or registered. Register another tool by
giving ob its OpenBindings document. Registration keeps a local copy.
It does not send an offer to an Interface Receiver.

A provider can add support for pulling a source or calling a binding.
This build can register pull providers. Invoke providers need a
streaming binding, which the built-in kinds do not provide.

Higher preference for the job comes first. At equal preference, built-in
support comes first, then the earlier registration. Run ob kind <kind>
to see which provider ob would use.

Set OB_CONFIG_DIR to use a separate directory in CI. See
'ob help delegation' for the job requirements, selection rules and setup.

Commands:
  add        Register a provider
  list       List registrations
  remove     Remove a registration

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob provider <command> --help' for details."####;

pub(super) fn cmd_delegate_add() -> Command {
    leaf(
        "add",
        "Register a provider",
        PAGE_DELEGATE_ADD,
        "ob provider add [options] --job <job>... <provider-obi>",
    )
    .arg(positional("provider-obi", true, false))
    .arg(
        choice("job", &["pull", "invoke"])
            .required(true)
            .action(ArgAction::Append),
    )
    .arg(repeated("preference").value_name("JOB=NUMBER"))
    .arg(format(&["text", "json"]))
}
const PAGE_DELEGATE_ADD: &str = r####"Register a provider

Usage: ob provider add [options] --job <job>... <provider-obi>

Register another tool as a provider for one or more jobs. ob reads the
tool's OBI, which must be conformant (ob help documents), keeps a copy
exactly as given, and checks, for each job requested, that the OBI's
operations correspond to one of the job's accepted interfaces
(ob help delegation). Admission proceeds on the provider's correspondence
claim: it is refused only when an accepted interface's operation key
identifies no operation of the OBI, or a comparison establishes that two
contracts are incompatible, or when ob could not call the provider for the
job: the job's operation, or listKinds, has no binding ob would call it
through, as ob help delegation says (for invoke, no kind built into this
ob carries invokeBinding's stream of frames, so an invoke registration is
refused). A comparison that cannot decide does not refuse; ob reports it
in a warning. A refusal names each missing key and each difference, in
ob compat's words. Every job requested is admitted, or nothing is
registered. A URL fetches the document. Registration never calls a job.

On success ob prints the ID it assigned to the registration. ob keeps
the registration, with its copy, under its per-user config directory, or
under OB_CONFIG_DIR when that is set (ob provider --help). Adding the
same OBI again creates a second registration; to change one, remove it
and add it again. It warns, as ob validate does, when the data of a
source or binding fails the check of a kind built into this ob.

--preference takes JOB=NUMBER and sets this provider's preference for a
requested job: any finite number, negative and fractional included, kept
exactly as given (an explicit zero too). It ranks the provider under the
job's rule (see 'ob help delegation'): at 0, the effective preference
without one, it comes after built-in support; a positive one puts it ahead
of built-in support, and a negative one makes it a last resort. It counts
for every kind the provider supports for the job and never pins the
provider, however large. It belongs to ob's registration and is unrelated
to a binding's preference in a document.

-F json prints a report whose delegate member is the registration: id,
interface (the retained OBI), jobs, and jobPreferences.

Arguments:
  <provider-obi>    The provider's OBI: a path, - for standard input, or a
                    URL (ob help documents)

Options:
      --job <job>                  A job to register it for: pull or
                                   invoke (required, repeatable)
      --preference <JOB=NUMBER>    Its preference for a job (repeatable)
  -F, --format <format>            Output format: text or json
                                   [default: text]
  -h, --help                       Print help (see a summary with '-h')

Examples:
  # A protobuf puller preferred to built-in support
  ob provider add proto-puller.obi.json --job pull --preference pull=10

  # A tool a service publishes, served over HTTP
  ob provider add https://tools.example.com --job pull

  # A last resort, used only where nothing else supports the kind
  ob provider add slow-puller.obi.json --job pull --preference pull=-0.5

Exit status:
  0    registered
  1    no OBI is published at the URL given
  2    bad arguments (no --job, a job requested twice, a preference for a
       job not requested, a preference that is not a finite number), a
       file that does not exist, or a document ob cannot read
  3    refused, nothing registered: the OBI declares another OpenBindings
       line (ERR_UNSUPPORTED_VERSION), does not conform
       (ERR_DOCUMENT_NON_CONFORMANT), or its conformance is undetermined
       (ERR_DOCUMENT_UNDETERMINED); or it does not correspond to an
       accepted interface of a requested job, or ob could not call it
       for one (ERR_DELEGATE): the job's operation, or listKinds, has no
       binding ob would call it through, which for invoke is every
       registration this ob is given
  See 'ob help exit-codes'."####;

pub(super) fn cmd_delegate_remove() -> Command {
    leaf(
        "remove",
        "Remove a registration",
        PAGE_DELEGATE_REMOVE,
        "ob provider remove <id>",
    )
    .arg(positional("id", true, false))
}
const PAGE_DELEGATE_REMOVE: &str = r####"Remove a registration

Usage: ob provider remove <id>

Remove a registered provider. ob stops using it for every job and
deletes its copy of the provider's OBI and its preferences. An ID that
no registration has is already absent. ob says so and exits 0. A
script that removes what it registered can run twice.

Arguments:
  <id>    The registration's ID, as ob provider list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Remove one registration
  ob provider remove d_7f3a

Exit status:
  0    removed, or already absent
  2    bad arguments
  See 'ob help exit-codes'."####;

pub(super) fn cmd_delegate_list() -> Command {
    leaf(
        "list",
        "List registrations",
        PAGE_DELEGATE_LIST,
        "ob provider list [options]",
    )
    .arg(format(&["text", "json"]))
}
const PAGE_DELEGATE_LIST: &str = r####"List registrations

Usage: ob provider list [options]

List local registrations only. Use ob kind <kind> to see which provider
ob would use, including built-in support.

For each registration, show its ID, the name and version
label of its OBI, its jobs, and its explicit preferences. -F json prints
each registration in full, with its retained OBI.

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every registration
  ob provider list

  # Each registration's preferences, for a script
  ob provider list -F json | jq '.delegates[] | {id, jobPreferences}'

Exit status:
  0    listed, including when nothing is registered
  2    bad arguments
  See 'ob help exit-codes'."####;
