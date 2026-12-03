// Generated from the ob surface draft's help pages by gen_ob_surface.py; do not edit by hand.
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
    .arg(boolean("frames"))
    .arg(boolean("preflight"))
    .arg(duration("timeout").allow_hyphen_values(true))
}
const PAGE_INVOKE: &str = r####"Call an operation

Usage: ob invoke [options] <obi> <operation>

Call an operation, named by its key or one of its aliases, through one of
its bindings: ob sends each --input value and prints each output value, as
one line of JSON, as it arrives. --preflight calls nothing and prints what
the binding knows it will ask for. Given no operation, or a name close to
none of its operations, ob lists them, marking any with no binding.

The document must conform (ob help documents). One value and a stream
work the same way, in and out; the call finishes when the binding does.

Input: each --input is sent in order; then ob closes the input.
  --input VALUE   one value (JSON)
  --input @FILE   each JSON value in the file, read and checked before
                  the call opens (a pipe or device is read as - is)
  --input -       each JSON value read from standard input, as it
                  arrives, until it ends (Ctrl-D at a terminal)
  no --input      nothing; ob closes the input at once

Checks: each input value is checked against the input schema before it is
sent, and each output value against the output schema as it arrives; a
side with no schema is not checked. Inline values, a file's values and the
first value from -, a pipe or a device are checked before ob asks for
context or opens the call: one that is not JSON is bad input (exit 2), and
one that fails, or whose check gives no verdict, is refused (exit 3);
either way nothing is sent. A later value from -, a pipe or a device is
checked as it is read, after the call opened: one that fails ends the call
with ERR_OPERATION_VALIDATION_FAILED, one with no verdict with
ERR_SCHEMA_UNRESOLVED, and the call may have taken effect (exit 1). An
output value that fails or gets no verdict ends the call the same way.
ob never fetches a schema: when the input or output schema refers, even
indirectly, to one the document does not contain, ob refuses before
sending (ERR_EXTERNAL_SCHEMA), names each, and gives the ob bundle command
that embeds them, through ob show for a document read from a URL.

Errors: an error's message goes to standard error and, when the failure has
a code, ends with it: one the interfaces define for the call, such as
ERR_BINDING_NOT_FOUND or CONTEXT_REQUIRED; one the kind defines, such as
openbindings.openapi.status for an error status the binding does not map;
or one of ob's own, such as ERR_DOCUMENT_UNREADABLE. ob help interfaces
lists all but the kind's. When the service cannot be reached, hints give
the other bindings. Bad arguments, and input or context ob cannot read
before the call, have none (exit 2). The binding that carried the call is
named on standard error, so a script knows where to store context.

--frames prints every frame of the call on standard output instead of the
output values, one JSON object per line, as the interfaces define them and
with nothing added: each output, the binding closing its input early, and
the final complete or error frame. Every failure with a code ends with its
error frame, carrying the code and any data, such as a CONTEXT_REQUIRED
challenge, but not ob's message; one with none prints no frame.

Choosing a binding: --binding names one, by its key or by its source's
key, which names the operation's binding through that source (when there
are several there, ob lists them and stops, exit 3). Repeat it to give an
ordered list: ob uses the first one whose kind it can invoke and says
which one carried the call. The list is not failover: ob chooses before
the call, and when the call through the chosen binding fails, it does not
try the next one. A binding of another operation, a list with none ob can
invoke, and an operation with no binding ob can invoke are all
ERR_BINDING_NOT_FOUND (exit 2); for an operation the document only
consumes, the message names the dependency that consumes it; any other key
gets the close one or the list. ob never uses a binding you did not name.
Without --binding, ob uses the operation's only binding it can invoke; if
there are several, it lists them (ERR_BINDING_SELECTION_REQUIRED, exit 3).
Preference and deprecation are shown, never used to choose; ob warns
before a call through a deprecated operation or binding.

Context: what a binding needs beyond the input, such as a credential,
comes from what is stored for the binding's source (ob context --help says
how ob asks, stores, and treats a delegate), or from --context for this
call alone: a JSON object from @FILE or standard input, used in place of
the stored context, never merged with it. Inline JSON is refused, since
context holds secrets. A document read from standard input has no stored
context: give --context. A binding that lacks something answers
CONTEXT_REQUIRED, before any output or effect, with a message and the
schema of what to supply. At a terminal ob asks for it, offers to store
the answer, and tries again; otherwise, or with --no-input, it stops
(exit 3) and gives the ob context set command, or --context for one call.
Since set replaces what is stored, the hint names the members the stored
object lacks and those it holds that the challenge does not ask for.

Before a call that runs something the source's or the binding's data
names, such as a command, ob says what a call under the kind does, as ob
kind <kind> shows it, and asks; --yes answers for a script, and --no-input
refuses the call.

--timeout gives the call a deadline, which ob keeps itself. It covers
everything the call does, reading the document and asking delegates
included, and it pauses while ob waits for a person: answering a
challenge, confirming a call that executes, or typing --context - at a
terminal. When it passes while ob is still reading the document, ob cannot
read it (exit 2), and nothing was sent; after that, ob cancels the call,
which ends with ERR_CANCELLED (exit 1; 4 with --preflight). Without
--timeout, ob sets no deadline for the call; reading a document by URL
gives up after 30 seconds, and a kind may bound its own requests.

--preflight calls nothing. It prints one line of JSON, an object with
binding and source, the keys the answer is about, and challenge, what the
binding knows it will ask for (message and schema) exactly as it returned
it, or null when it knows of nothing. Preflight gets the context the call
would get, so once the stored context or --context holds what the binding
needs, it answers null. At a terminal it also acquires what is missing and
offers to store it; otherwise, when something is missing, it prints the
error: line ob invoke would print, and how to supply it (exit 3). It is
advice: exit 0 means no requirement the binding knows of is missing, not
that the call will need nothing. In a CI job, with nothing stored (invoke
takes no -F: standard output is always JSON values, here shortened, and
notes go to standard error, here wrapped):

  $ ob invoke tasks.obi.json listTasks --preflight
  {"binding":"listTasks.http","source":"httpApi","challenge":{...}}
  error: listTasks.http needs context that is not stored for httpApi:
  The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)
  hint: supply it with ob context set tasks.obi.json httpApi - (an object
  the schema above describes), or for one call with --context @FILE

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
      --yes                   Run a call that executes without asking
      --no-input              Ask nothing, even at a terminal
      --frames                Print every frame of the call
      --preflight             Print the binding's challenge, acquire what
                              is missing at a terminal, call nothing
      --timeout <duration>    A deadline for the call, such as 30s
  -h, --help                  Print help (see a summary with '-h')

Examples:
  # Call an operation through its binding to one source, with one input
  ob invoke tasks.obi.json createTask --binding httpApi \
      --input '{"title":"Plan the release"}'

  # Call the operation a service publishes, by an alias, with a deadline
  ob invoke https://api.example.com acme.tasks.listTasks --timeout 30s

  # In CI: what the binding will ask for, then the call with a context file
  ob invoke tasks.obi.json listTasks --preflight
  ob invoke tasks.obi.json listTasks --context @ci-context.json

Exit status:
  0    the call completed; with --preflight, no requirement the binding
       knows of is missing
  1    the call began but did not complete, and may have taken effect,
       as the error says: the operation reported an error, an output
       value failed, got no verdict or could not be written, a later
       input value from -, a pipe or a device did either, or the deadline
       passed; or no OBI is published at the origin given (nothing sent)
  2    nothing was sent: bad arguments (such as --frames with
       --preflight, or inline JSON as --context), no <operation> (ob
       lists the operations), a name or binding key that identifies
       nothing, no binding ob can invoke, a file that does not exist,
       input ob cannot read, a first value from - that is not JSON, a
       document ob could not read before the deadline, or a service the
       binding could not reach
  3    refused, with no effect: ob refused before sending (the document
       does not conform, an external schema, an inline or file input
       value, or a first value from -, that failed, a call that executes
       not confirmed, missing context ob cannot ask for, or several
       bindings, or several through the source named, and none chosen), or
       the binding answered CONTEXT_REQUIRED or ERR_REFUSED (output
       printed before ERR_REFUSED stays printed); with --preflight, also a
       requirement ob cannot ask for, or ERR_REFUSED
  4    with --preflight: the binding could not answer
  130  cancelled (Ctrl-C)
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

Context is what a call needs that the operation is not about: a
credential, an approval, a configuration value. The operation's input is
what the call is about; context is what reaching the service takes. A
binding that lacks it asks with a CONTEXT_REQUIRED challenge: a message
saying why, and a JSON Schema of the object to supply next time. The kind
describes; ob acquires, at a terminal or from what you stored; the kind
consumes. The object's members are whatever that schema described; ob
defines none of them, and never writes context into a document.

When ob invoke meets a challenge at a terminal, it asks for each value
the schema describes, naming it by its schema title, or, for a property
the schema marks oauth2, offers to sign in through your browser, naming
the hosts the sign-in reaches first. What the kind says of a challenge
or a value follows the kind's name; ob does not know where a kind sends
a call, and names no host for it. It offers to store the answer for the
source, beside what is already stored for it: the members it acquired are
added, and only those it asked for again are replaced, as its summary
says. A choice among an operation's alternatives, such as the security
alternative and the server the OpenAPI kinds elect, is stored for that
operation; ob gives it to another operation only where that one offers it
and no other stored choice fits, and ob context set --operation stores one
from a script. An answer you decline to store serves that run alone, and a
warning says so, with the ob context set command that stores it. Then it
tries the call again. Without a terminal it stops (exit 3) and gives the
ob context set command, or --context for one call, and the ob invoke
--preflight command that prints the schema.

ob stores context per document and source entry, since context is about
reaching the service a source stands for: the key is the document's
path, made absolute, or its URL, and the source's exact entry in it, its
key, its kind and its data, with absent data distinct from null. A
source whose key, kind or data changes starts with no stored context,
and its kind asks again for what it needs. A document read from standard
input has no key and so no stored context. A binding gets only the context
stored for its own source's entry, whole, with the choices stored for its
operation in place of the source's; a kind reading a source for ob source
add or ob source pull gets the source's. A source renamed, changed or
removed in your editor leaves its record unused, never handed to another
entry: ob context list marks it stale, with the ob context remove command
that removes it. When a document has nothing stored for a source, and one
stale record for the same entry is kept under another path, as moving the
document leaves it, ob invoke at a terminal offers to move that record,
its choices included, the first time the binding asks for context; the
original of a copy still has the entry, so its record stays. ob source add
--replace keeps a source's record when the kind and data are unchanged,
and otherwise removes it, unless the kind is a built-in OpenAPI kind and
stays: then --keep-context, or a yes at a terminal, keeps the record,
choices included, for the new data, as a newer description brings, and a
replace that removes it names --keep-context in a hint. ob source pull
--apply drops it when it changes the source entry. A document's URL names
its records, query included, in listings and commands, so keep a secret
out of it.

--context on ob invoke, ob source add and ob source pull gives one run its
context in place of what is stored; the two never merge. ob never changes
a value --context gives: when the binding wants another, such as a
security alternative the operation offers in place of one it does not, the
call stops with the challenge (exit 3).

Stored context lives in the OS keychain where there is one (macOS
Keychain, Windows Credential Manager, the Secret Service), otherwise in
files under ob's per-user config directory, with the directory mode 0700,
files 0600 and no access list. ob refuses the store, or a file in it, that
another user owns or that its mode or an access list opens to others,
with the chmod that repairs it; the directories above it are not checked.
OB_CONFIG_DIR points ob at another directory for all its per-user state
(stored context and delegate registrations), kept there as plain files,
so a CI job can use a throwaway store.

Stored context and --context are never sent to a delegate, which
acquires its own context (ob delegate --help), so context stored for a
source whose kind ob supports only through a delegate is never used. A
delegate reached through the built-in kinds, over HTTP, cannot ask for
context either: those kinds carry none of a delegate's own errors, and an
API that needs context makes the delegate one ob could not ask. In CI,
configure the delegate's own context.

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
}
const PAGE_CONTEXT_SET: &str = r####"Store the context for a source

Usage: ob context set [options] <obi> <source> <value>

Store the context object for one source of a document: the JSON object a
challenge's schema described, read from <value>: - for standard input,
or @FILE. Secrets never go on the command line, where shell history
keeps them, so inline JSON is refused (exit 2). At a terminal, give -
and ob reads until the input ends. Storing what is already stored is "no
change"; storing replaces the whole object, and when it replaces one, the
summary names the members added, replaced, kept and removed, against what
was stored, as ob invoke's does. The choices stored for the source's
operations stay: they are no member of the object, and ob context remove
removes them with it.

ob gives this object, whole, to a binding of <source> when it invokes,
with any choice stored for the binding's operation in place of the
object's, and to the kind when it checks or pulls the source. Which
members the object needs is what the last challenge's schema said: ob
invoke --preflight prints it, ob source add and ob source pull print it
when they stop for want of context, and ob invoke, when it stops, gives
the --preflight command and names what the stored object lacks. ob does
not check the object against that schema here: the kind consumes it on the
next attempt and challenges again if something is missing.

With --operation, the object holds the choices for one operation of
<source>, named by its key or an alias: the members its kind elects per
call, security and server for the built-in OpenAPI kinds, as an answer at
a terminal stores them. It replaces the choices stored for that operation
alone, and a binding of it gets them in place of the source object's; the
source object stays, and every other operation's binding still gets it
whole. Any other member, such as a credential, belongs to the source
object, so ob refuses it (exit 2), as it refuses an empty object, a name
that identifies no operation, an operation with no binding to <source>,
and a kind that names no such choice.

Windows Credential Manager holds a record, the source's object and every
operation's choices together, to 2,560 bytes: storing more is refused
(exit 2) and leaves the record as it was. ob context remove --operation
makes room, and OB_CONFIG_DIR keeps the store in files instead (ob context
--help).

The document is identified by its path, made absolute, or by its URL;
<source> is the source's key in it. ob reads the document for that
source's entry, its kind and its data, and stores the object against
that exact entry; the document is never changed. When the document
cannot be read, or has no source under <source>, ob stores nothing and
exits 2, since there is no entry to store the object against; for a key
it does not have, ob names the closest source, or lists the document's
sources. A source not yet in the document takes its context from ob
source add <obi> <key> --context @FILE, for the kind's check.

Arguments:
  <obi>       The document: a path or a URL
  <source>    The source's key in the document
  <value>     The context object: - for standard input, or @FILE

Options:
      --operation <name>    Store the object for this operation alone, by
                            key or alias: its choices
  -h, --help                Print help (see a summary with '-h')

Examples:
  # From a secret in the environment; when it is not set, jq fails and
  # nothing is stored
  jq -n '{accessToken: (env.TASKS_TOKEN // error("TASKS_TOKEN is not set"))}' \
      | ob context set tasks.obi.json httpApi -

  # From a file a CI job provides
  ob context set tasks.obi.json httpApi @ci-context.json

  # Pasted at a terminal, ending with Ctrl-D
  ob context set tasks.obi.json httpApi -

  # The server one operation calls, from a script
  echo '{"server":{"url":"https://eu.api.example.com","variables":{}}}' \
      | ob context set tasks.obi.json httpApi --operation getReport -

Exit status:
  0    stored, or no change
  1    no OBI is published at the origin given as <obi>; nothing was
       stored
  2    bad arguments, such as inline JSON as <value>, a file that does not
       exist, or input that is not a JSON object; <obi> cannot be read, or
       has no source <source>; with --operation, a name that identifies no
       operation bound to <source>, or an object with other members than
       its kind's choices; on Windows, a record over 2,560 bytes; nothing
       was stored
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

List each document and source that has stored context, the names in each
object at every depth, such as origins and scheme names, and the choices
stored for each operation, with every value masked; given a document, only
its sources, and given a source too, that one record. A document under the
current directory is shown by its path from there, as you would type it,
and any other by its absolute path or URL. -F json prints contexts, each
with document (always the absolute path, or the URL), source and context,
the object as stored but for each value that is not an object, shown as
{"masked":true}, and choices, when there are any, each operation's object
masked the same way. ob never prints a stored value: the kind that asked
for it is its only reader.

STALE says whether a call would still use each record: yes when its
document is gone or no longer has the source, or the source now has
another kind or data; no when the record matches the source's entry; not
checked for a URL, which listing does not fetch, or a document ob cannot
read. A hint gives, for each stale record, the ob context remove command
that removes it, and -F json gives each record stale, true or false
(absent when not checked). A record with no members shows - for them. A
record ob cannot read is named in a warning, with the command that
removes it, and the others are listed.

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
  # Every stored context, its values masked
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
}
const PAGE_CONTEXT_REMOVE: &str = r####"Remove the context stored for a source

Usage: ob context remove [options] <obi> <source>

Remove the context object stored for one source of a document, with the
choices stored for its operations. To change a member, store the whole
object again with ob context set. A stored record is removed whatever the
document now holds, so a record ob context list marks stale is removed the
same way.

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
  -h, --help                Print help (see a summary with '-h')

Examples:
  # Remove what is stored for one source
  ob context remove tasks.obi.json httpApi

  # Remove the choices stored for one operation
  ob context remove tasks.obi.json httpApi --operation getReport

Exit status:
  0    removed, or already absent
  1    nothing is stored, and no OBI is published at the origin given as
       <obi>
  2    bad arguments; or nothing is stored, and <obi> cannot be read or
       has no source <source>, or --operation names no operation bound to
       <source>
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

A kind is the exact string a source carries to say how its data and its
bindings' data are read. Kinds are compared whole: local.openapi-3.1.r3
and local.openapi-3.0.r3 are unrelated kinds, and so are two strings that
differ only in case. Support is per exact kind and per operation, built
in or through a delegate: check (ob source add), pull (ob source pull)
and invoke (ob invoke) are supported separately, so ob may support a kind
for invoke and not for pull (ob help interfaces says where the names come
from). ob kind reports what this installation can do with a kind; it
never judges a document, which may use any kind.

This ob has two kinds built in, local.openapi-3.1.r3 for OpenAPI 3.1
documents and local.openapi-3.0.r3 for OpenAPI 3.0 documents, and the
HTTP APIs they describe. They are previews under private names: how
their operations take input, report error responses and use credentials
may change, and a changed kind takes a new name. Other kinds come
through delegates (ob delegate --help).

Listing. Each kind is shown with the operations it is supported for and
whether that support is built in or comes from a delegate, given by its
registration ID; a kind supported by more than one provider is listed
once for each. For a delegate, the list is what the delegate advertises.
When a delegate cannot be asked, ob lists the rest and warns, naming it.
-F json prints kinds (kind, supports as the interfaces' operation keys,
provider: built-in or a delegate's registration ID, and preview: true
for a preview kind) and unasked, the delegates that could not be asked
(delegate, reason, message, and code where the failure has one).

Describing. ob consults one provider's descriptor for the kind: the one
it would pull the kind with, or, where nothing pulls it, invoke it with.
It shows a description of what the kind reads and how its bindings reach
their targets, every line indented two spaces, the first too, so no line
a delegate gives passes for one of ob's; the operations the provider
supports it for, and for each what it does, in one sentence, ending
(executes nothing on this machine) or (executes what its data names):
its check (ob source add asks before a check that executes), its pull
(ob source pull asks before a pull that executes) and a call under it
(ob invoke asks before a call that executes); then its source-data
schema and its binding-data schema, which ob source add prompts from and
ob validate --kinds checks against. An agent fills them as it fills any
JSON Schema. The built-in OpenAPI kinds say (built in, preview), how an
operation's input becomes a request (the native request of path, query,
header, cookie and body, or a member map in the binding naming the input
member for each part) and how responses become its output (a 2xx's
content; another status fails the call unless the binding's failure
lists it).

Last, for each job, pull and invoke, the provider ob would use and why,
under the rule in ob delegate --help: the only one that supports the
kind (where a delegate could not be asked, the only one that answered
for it), the higher preference, built-in support first at equal
preference, or the earlier registration. A delegate that could not be
asked, or whose description of the kind fails or lacks the job, is
passed over with a warning, and the next in rank is used; it is named,
with whether its preference might have ranked it first.

-F json prints the provider's description exactly as returned (kind,
description, supports, check, pull and invoke, each with description and
executes and present exactly when supports names its operation,
sourceData, bindingData) with provider added (built-in, or the
delegate's registration ID), preview: true for a preview kind, and jobs:
for pull and invoke, job, provider (absent when nothing supports the
kind for it), reason (only-supporter, higher-preference, built-in-at-tie
or earlier-registration) and candidates in rank order, each with
provider, preference (0 for built-in) and supported, or answered false
with a reason, message and code for a delegate that could not be asked.

A kind nothing supports is a definite no, not an error: ob prints the
kind with nothing in its supports (Supports none, or supports empty in
JSON) and exits 1, with a hint naming a supported kind whose name is
close, and no provider lines, since there is nothing to choose. When
nothing that could be asked supports it but a registered delegate could
not be asked, ob cannot answer: it prints no report, warns about the
delegate, and exits 4 with an error.

Arguments:
  <kind>    An exact kind, such as local.openapi-3.1.r3; without one, ob
            lists the kinds it supports

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every kind this ob supports, and for what
  ob kind

  # A built-in kind (a preview): what it reads, does and stores
  ob kind local.openapi-3.1.r3

  # Its source-data schema, which ob source add prompts from
  ob kind local.openapi-3.1.r3 -F json | jq .sourceData

  # The kinds ob can invoke, for a script
  ob kind -F json | jq -r \
      --arg op openbindings.binding-invoker.invokeBinding \
      '.kinds[] | select(.supports | index($op)).kind'

Exit status:
  0    listed, including when no kind is supported; or described
  1    nothing supports the kind given
  2    bad arguments
  4    no verdict: nothing that could be asked supports the kind, and a
       registered delegate could not be asked
  See 'ob help exit-codes'."####;

pub(super) fn cmd_delegate() -> Command {
    group(
        "delegate",
        "Let other tools do jobs for ob",
        PAGE_DELEGATE,
        "ob delegate <command> [options]",
    )
    .subcommand(cmd_delegate_add())
    .subcommand(cmd_delegate_list())
    .subcommand(cmd_delegate_remove())
}
const PAGE_DELEGATE: &str = r####"Let other tools do jobs for ob

Usage: ob delegate <command> [options]

A delegate is another tool, described by its own OBI, that does a job for
ob (pull or invoke), so that this ob supports more kinds. Registering one
checks that its operations correspond to an interface the job accepts,
keeps a copy of its OBI, and gives the registration an ID and a
preference per job, as the Delegate Manager interface describes. A
delegate for either job also implements the Kind Descriptor for its
kinds, which answers ob kind and checks a source entry for
ob source add; where several providers carry a kind,
ob consults the descriptor of the one it would pull the kind with, or,
where nothing pulls it, invoke it with.

ob reaches a delegate by calling the operations its OBI declares, through
bindings of a kind ob invokes built in. The built-in OpenAPI kinds carry
one value each way per call, so an HTTP API they describe can serve
every operation of the pull job, and the Kind Descriptor and
preflightBinding operations of the invoke job, but not invokeBinding,
which exchanges a stream of frames. ob delegate add refuses a registration
ob could not call for a job: one where the job's operation (pullSource,
invokeBinding) or listKinds, which ob asks to choose a delegate, has no
binding ob would call it through, as a call chooses one: none of a kind
ob invokes built in, two that nothing chooses between, or, for
invokeBinding, none that carries a stream of frames. No kind built into
this ob carries one, so it registers no invoke delegate yet. It warns when
describeKind has no such binding. A command asks only the delegates it
needs: ob invoke asks the ones registered for invoke, ob source pull the
ones registered for pull, and commands that need a kind's descriptor
(ob kind, ob source add, ob validate --kinds) ask both. Each listKinds
or describeKind question has 5 seconds: a delegate that has not answered
by then is skipped as could not be asked, with a warning naming the
cause, and ob goes on without it. A check or a pull is not a question:
it has its kind's limits. An answer that is not what its operation
returns is named by where it fails that operation's output schema, each
problem on a line, as ob validate lists a failing value's.

ob keeps registrations, with its copy of each delegate's OBI, under its
per-user config directory. ob refuses a registration, or the directory
that holds them, that another user owns or that its mode or an access
list opens to others, as it refuses stored context (ob context --help).
OB_CONFIG_DIR points ob at
another directory for all its per-user state, registrations and stored
context alike, so a CI job can register delegates in a throwaway store.

Jobs. Each job accepts operations copied unchanged, with the schemas
they reference, from the published interfaces (ob help interfaces): for
pull, the Source Puller 0.1.0's pullSource; for invoke, the Binding
Invoker 0.1.0's invokeBinding and preflightBinding; and for both, the
Kind Descriptor 0.1.0's listKinds and describeKind, for the kinds the
delegate supports. Their keys:

  pull      openbindings.source-puller.pullSource
  invoke    openbindings.binding-invoker.invokeBinding
            openbindings.binding-invoker.preflightBinding
  both      openbindings.kind-descriptor.listKinds
            openbindings.kind-descriptor.describeKind

A delegate may also carry the Kind Descriptor's checkSource, which
ob source add calls. A delegate is admitted for a job when each of the
job's keys is a key or alias in its OBI and no comparison establishes
that their contracts are incompatible; a refusal names each difference.
To start a delegate's OBI, copy the operations in, with every schema
they reach, then write a binding for each in your editor:

  ob init tool.obi.json
  ob merge tool.obi.json \
      https://openbindings.com/interfaces/source-puller/0.1.json
  ob merge tool.obi.json \
      https://openbindings.com/interfaces/kind-descriptor/0.1.json \
      --operation openbindings.kind-descriptor.listKinds \
      --operation openbindings.kind-descriptor.describeKind

For invoke, merge binding-invoker/0.1.json in place of source-puller's.
A local copy of a file works as <from> in its place. The operations'
examples hold whole requests and answers, which a delegate's own answers
can follow:

  ob show tool.obi.json openbindings.source-puller.pullSource

ob compat checks a tool's OBI against an interface before it is
registered, but it matches every published name, aliases included, so it
can report a correspondence that admission, which matches the
interface's keys only, does not accept; give it --check-as realized, the
only side admission checks.

A registration makes a delegate a candidate, not a trusted party. Every
job chooses by the same rule, which ob documents and follows, as the
Delegate Manager requires:

  eligible      Built-in support for the kind, and each delegate
                registered for the job whose Kind Descriptor says it
                supports the kind for the job's operation. Kinds enter
                only here: a registration names jobs, never kinds.
  rank          By preference for the job, higher first. Built-in
                support is a fixed candidate at preference 0, and a
                delegate with no preference counts as 0. At equal
                preference, built-in support comes first, then the
                earlier registration.
  unreachable   A delegate that cannot be asked is skipped, with a
                warning naming the provider used in its place; ob kind
                <kind>, whose rows name that provider, says instead when
                its preference would have ranked it first.
  use           ob uses the highest-ranked eligible provider. Once a
                call has begun, it never tries another, and a preference
                never pins a provider, however large.

So a delegate registered without a preference changes nothing ob already
does; a positive preference puts it ahead of built-in support, and a
negative one makes it a last resort. A delegate whose preferences are
all 0 or below cannot rank above built-in support, so a command that
consults only kinds built-in support covers does not ask it. A
preference counts for every kind the delegate supports for the job: ob
has no per-kind choice of provider; choosing by kind, or by other logic
of your own, is for an application built on the SDK. ob kind <kind>
shows the choice for one kind.

Stored context and --context never go to a delegate: they are for ob's
own calls only, because the interfaces forbid choosing a secret's
recipient by delegate preference or registration. A delegate acquires
its own context, so context stored for a source whose kind only a
delegate supports is never used. One reached through the built-in kinds,
over HTTP, cannot ask for context: those kinds carry none of the
delegate's own errors, and an API that needs context makes it a delegate
ob could not ask. In CI, configure the delegate's own context. A delegate
that pulls receives the whole document, every source's data included.

Commands:
  add        Register a delegate
  list       List registrations
  remove     Remove a registration

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob delegate <command> --help' for details."####;

pub(super) fn cmd_delegate_add() -> Command {
    leaf(
        "add",
        "Register a delegate",
        PAGE_DELEGATE_ADD,
        "ob delegate add [options] --job <job>... <delegate-obi>",
    )
    .arg(positional("delegate-obi", true, false))
    .arg(
        choice("job", &["pull", "invoke"])
            .required(true)
            .action(ArgAction::Append),
    )
    .arg(repeated("preference").value_name("JOB=NUMBER"))
    .arg(format(&["text", "json"]))
}
const PAGE_DELEGATE_ADD: &str = r####"Register a delegate

Usage: ob delegate add [options] --job <job>... <delegate-obi>

Register another tool as a delegate for one or more jobs. ob reads the
tool's OBI, which must be conformant (ob help documents), keeps a copy
exactly as given, and checks, for each job requested, that the OBI's
operations correspond to one of the job's accepted interfaces
(ob delegate --help). Admission proceeds on the delegate's correspondence
claim: it is refused only when an accepted interface's operation key
identifies no operation of the OBI, or a comparison establishes that two
contracts are incompatible, or when ob could not call the delegate for the
job: the job's operation, or listKinds, has no binding ob would call it
through, as ob delegate --help says (for invoke, no kind built into this
ob carries invokeBinding's stream of frames, so an invoke registration is
refused). A comparison that cannot decide does not refuse; ob reports it
in a warning. A refusal names each missing key and each difference, in
ob compat's words. Every job requested is admitted, or nothing is
registered. Registering calls nothing.

On success ob prints the ID it assigned to the registration. ob keeps
the registration, with its copy, under its per-user config directory, or
under OB_CONFIG_DIR when that is set (ob delegate --help). Adding the
same OBI again creates a second registration; to change one, remove it
and add it again. It warns, as ob validate does, when the data of a
source or binding fails the check of a kind built into this ob.

--preference takes JOB=NUMBER and sets this delegate's preference for a
requested job: any finite number, negative and fractional included, kept
exactly as given (an explicit zero too). It ranks the delegate under the
job's rule (ob delegate --help): at 0, the effective preference without one,
it comes after built-in support; a positive one puts it ahead of built-in
support, and a negative one makes it a last resort. It counts for every kind
the delegate supports for the job and never pins the delegate, however
large. It belongs to ob's registration and is unrelated to a binding's
preference in a document.

-F json prints a report whose delegate member is the registration: id,
interface (the retained OBI), jobs, and jobPreferences.

Arguments:
  <delegate-obi>    The delegate's OBI: a path, - for standard input, or a
                    URL (ob help documents)

Options:
      --job <job>                  A job to register it for: pull or
                                   invoke (required, repeatable)
      --preference <JOB=NUMBER>    Its preference for a job (repeatable)
  -F, --format <format>            Output format: text or json
                                   [default: text]
  -h, --help                       Print help (see a summary with '-h')

Examples:
  # A protobuf puller, a delegate that provides a kind such as
  # example.grpc@1, preferred to built-in support
  ob delegate add proto-puller.obi.json --job pull --preference pull=10

  # A tool a service publishes, served over HTTP
  ob delegate add https://tools.example.com --job pull

  # A last resort, used only where nothing else supports the kind
  ob delegate add slow-puller.obi.json --job pull --preference pull=-0.5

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
        "ob delegate remove <id>",
    )
    .arg(positional("id", true, false))
}
const PAGE_DELEGATE_REMOVE: &str = r####"Remove a registration

Usage: ob delegate remove <id>

Remove a registered delegate. ob stops using it for every job and
deletes its copy of the delegate's OBI and its preferences. An ID that
no registration has is already absent: ob says so and exits 0, as the
Delegate Manager's own operation does, so a script that removes what it
registered can run twice.

Arguments:
  <id>    The registration's ID, as ob delegate list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Remove one registration
  ob delegate remove d_7f3a

  # Remove every delegate registered for invoke
  ob delegate list -F json \
      | jq -r '.delegates[] | select(.jobs | index("invoke")).id' \
      | xargs -n1 ob delegate remove

Exit status:
  0    removed, or already absent
  2    bad arguments
  See 'ob help exit-codes'."####;

pub(super) fn cmd_delegate_list() -> Command {
    leaf(
        "list",
        "List registrations",
        PAGE_DELEGATE_LIST,
        "ob delegate list [options]",
    )
    .arg(format(&["text", "json"]))
}
const PAGE_DELEGATE_LIST: &str = r####"List registrations

Usage: ob delegate list [options]

List registered delegates: each registration's ID, the name and version
label of its OBI, its jobs, and its explicit preferences. -F json prints
each registration in full, with its retained OBI.

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every registration
  ob delegate list

  # Each registration's preferences, for a script
  ob delegate list -F json | jq '.delegates[] | {id, jobPreferences}'

Exit status:
  0    listed, including when nothing is registered
  2    bad arguments
  See 'ob help exit-codes'."####;
