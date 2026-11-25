// Generated from the ob surface draft's help pages by gen_ob_surface.py; do not edit by hand.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_invoke(), cmd_context(), cmd_kind(), cmd_delegate()]
}

pub(super) fn cmd_invoke() -> Command {
    leaf("invoke", "Call an operation", PAGE_INVOKE, "ob invoke [options] <obi> <operation>")
        .arg(positional("obi", "The document: a path, - for standard input, or a URL (ob help documents)", true, false))
        .arg(positional("operation", "The operation's key or one of its aliases; without it, ob lists the operations", false, false))
        .arg(repeated("input", "A value to send: JSON, @FILE, or - to stream from standard input (repeatable, in order)").value_name("value").allow_hyphen_values(true))
        .arg(repeated("binding", "Use this binding; repeat for an ordered list, read before the call (not failover)").value_name("key"))
        .arg(text("context", "Context for this call, a JSON object, in place of the stored context").value_name("@FILE|-"))
        .arg(boolean("yes", "Run a call that executes something without asking"))
        .arg(boolean("frames", "Print every frame of the call"))
        .arg(boolean("preflight", "Print the binding's challenge, acquire what is missing at a terminal, call nothing"))
        .arg(duration("timeout", "A deadline for the call, such as 30s; none unless given").allow_hyphen_values(true))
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
example.openapi.unreachable when the built-in kind could not reach the
service (exit 2, nothing sent; hints give the other bindings); or one of
ob's own, such as ERR_DOCUMENT_UNREADABLE. ob help interfaces lists all but
the kind's. Bad arguments, and input or context ob cannot read before the
call, have none (exit 2). The binding that carried the call is named on
standard error, so a script knows where to store context.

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
there are several, it stops and lists them
(ERR_BINDING_SELECTION_REQUIRED, exit 3). Preference and deprecation are
shown, never used to choose.

Context: what a binding needs beyond the input, such as a credential,
comes from what is stored for the binding's source (ob context --help says
how ob asks, stores, and treats a delegate), or from --context for this
call alone: a JSON object from @FILE or standard input, used in place of
the stored context, never merged with it. Inline JSON is refused, since
context holds secrets. A document read from standard input has no stored
context: give --context. A binding that lacks something answers
CONTEXT_REQUIRED, before any output or effect, with a message and the
schema of what to supply. At a terminal ob asks for it, offers to store
the answer, and tries again; otherwise it stops (exit 3) and gives the ob
context set command, or --context for one call. Since set replaces what is
stored, the hint names the stored members the challenge does not ask for,
to keep.

Before a call that runs something the source's or the binding's data
names, such as a command, ob says what a call under the kind does, as
ob kind <kind> shows it, and asks; --yes answers for a script.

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
binding and source, the keys the answer is about, and challenge, what
the binding knows it will ask for (message and schema) exactly as it
returned it, or null when it knows of nothing. Preflight gets the
context the call would get, so once the stored context or --context
holds what the binding needs, it answers null. At a terminal it also
acquires what is missing and offers to store it; otherwise, when
something is missing, it prints the error: line ob invoke would print,
and how to supply it (exit 3). It is advice: exit 0 means no requirement
the binding knows of is missing, not that the call will need nothing.
In a CI job, with nothing stored:

  $ ob invoke tasks.obi.json listTasks --preflight
  {"binding":"listTasks.http","source":"httpApi","challenge":{...}}
  error: listTasks.http needs context that is not stored for httpApi:
  The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)
  hint: supply it with ob context set tasks.obi.json httpApi - (an object
  the schema above describes), or for one call with --context @FILE

invoke takes no -F: standard output is always JSON values, here
shortened, and notes go to standard error, here wrapped.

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
  1    the call began but did not complete, and may have taken effect:
       the operation reported an error, an output value failed or got
       no verdict, a later input value from -, a pipe or a device did
       either, or the deadline passed; or no OBI is published at the
       origin given (nothing was sent)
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
the schema marks oauth2, offers to sign in through your browser. What
the kind says of a challenge or a value follows the kind's name; ob does
not know where a kind sends a call, and names no host. It offers to
store the answer for the source, beside what is already stored for it:
the members it acquired are added, and only those it asked for again are
replaced, as its summary says. An answer you decline to store serves
that run alone, and a warning says so, with the ob context set command
that stores it. Then it tries the call again. Without a terminal it
stops (exit 3) and gives the ob context set command, with the schema ob
invoke --preflight prints, or --context for one call.

ob stores context per document and source entry, since context is about
reaching the service a source stands for: the key is the document's
path, made absolute, or its URL, and the source's exact entry in it, its
key, its kind and its data, with absent data distinct from null. A
source whose key, kind or data changes starts with no stored context,
and its kind asks again for what it needs. A document read from standard
input has no key and so no stored context. A binding gets only the
context stored for its own source's entry, whole; a kind reading a
source for ob source add or ob source pull gets the same. A source
renamed, changed or removed in your editor leaves its record unused,
never handed to another entry: ob context list marks it stale, with the
ob context remove command that removes it. ob source add --replace keeps
a source's record only when the kind and data are unchanged, and ob
source pull --apply drops it when it changes the source entry. A
document's URL names its records, query included, in listings and
commands, so keep a secret out of it.

--context on ob invoke, ob source add and ob source pull gives one run
its context in place of what is stored; the two never merge.

Stored context lives in the OS keychain where there is one (macOS
Keychain, Windows Credential Manager, the Secret Service), otherwise in
files under ob's per-user config directory, with the directory mode 0700
and files 0600. OB_CONFIG_DIR points ob at another directory for all its
per-user state (stored context and delegate registrations), kept there as
plain files, so a CI job can use a throwaway store.

Stored context and --context are never sent to a delegate, which
acquires its own context (ob delegate --help). When a delegate asks for
context during a call, ob names the delegate and the source it asks
about and, at a terminal, sends what you enter for that attempt only;
otherwise it refuses (exit 3). In CI, configure the delegate's own
context.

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
        "ob context set <obi> <source> <value>",
    )
    .arg(positional(
        "obi",
        "The document: a path or a URL",
        true,
        false,
    ))
    .arg(positional(
        "source",
        "The source's key in the document",
        true,
        false,
    ))
    .arg(positional(
        "value",
        "The context object: - for standard input, or @FILE",
        true,
        false,
    ))
}
const PAGE_CONTEXT_SET: &str = r####"Store the context for a source

Usage: ob context set <obi> <source> <value>

Store the context object for one source of a document: the JSON object a
challenge's schema described, read from <value>: - for standard input,
or @FILE. Secrets never go on the command line, where shell history
keeps them, so inline JSON is refused (exit 2). At a terminal, give -
and ob reads until the input ends. Storing what is already stored is
"no change"; storing replaces the whole object, and when it replaces
one, the summary names the members added, replaced, kept and removed,
against what was stored, as ob invoke's does.

ob gives this object, whole, to a binding of <source> when it invokes,
and to the kind when it checks or pulls the source. Which members the
object needs is what the last challenge's schema said: ob invoke
--preflight prints it, and ob invoke, ob source add and ob source pull
print the same schema when they stop for want of context. ob does not
check the object against that schema here: the kind consumes it on the
next attempt and challenges again if something is missing.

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
  -h, --help    Print help (see a summary with '-h')

Examples:
  # From a secret in the environment; when it is not set, jq fails and
  # nothing is stored
  jq -n '{accessToken: (env.TASKS_TOKEN // error("TASKS_TOKEN is not set"))}' \
      | ob context set tasks.obi.json httpApi -

  # From a file a CI job provides
  ob context set tasks.obi.json httpApi @ci-context.json

  # Pasted at a terminal, ending with Ctrl-D
  ob context set tasks.obi.json httpApi -

Exit status:
  0    stored, or no change
  1    no OBI is published at the origin given as <obi>; nothing was
       stored
  2    bad arguments, such as inline JSON as <value>, a file that does not
       exist, or input that is not a JSON object; <obi> cannot be read, or
       has no source <source>; nothing was stored
  3    refused: <obi> declares a version outside the 0.2 line; nothing was
       stored
  See 'ob help exit-codes'."####;

pub(super) fn cmd_context_list() -> Command {
    leaf(
        "list",
        "List the sources that have stored context",
        PAGE_CONTEXT_LIST,
        "ob context list [options] [<obi> [<source>]]",
    )
    .arg(positional(
        "obi",
        "Only this document: a path or a URL",
        false,
        false,
    ))
    .arg(positional("source", "Only this source's record", false, false).requires("obi"))
    .arg(format(&["text", "json"]))
}
const PAGE_CONTEXT_LIST: &str = r####"List the sources that have stored context

Usage: ob context list [options] [<obi> [<source>]]

List each document and source that has stored context, and the members
of each object, with every value masked; given a document, only its
sources, and given a source too, that one record. A document under the
current directory is shown by its path from there, as you would type it,
and any other by its absolute path or URL. -F json prints contexts, each
with document (always the absolute path, or the URL), source and
context, the object with each value shown as {"masked":true}. ob never
prints a stored value: the kind that asked for it is its only reader.

STALE says whether a call would still use each record: yes when its
document is gone or no longer has the source, or the source now has
another kind or data; no when the record matches the source's entry; not
checked for a URL, which listing does not fetch, or a document ob cannot
read. A hint gives the ob context remove command that removes a stale
record, and -F json gives each record stale, true or false (absent when
not checked). A record with no members shows - for them. A record ob
cannot read is named in a warning, with the command that removes it, and
the others are listed.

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
        "ob context remove <obi> <source>",
    )
    .arg(positional(
        "obi",
        "The document: a path or a URL, as ob context list shows it",
        true,
        false,
    ))
    .arg(positional(
        "source",
        "The source's key in the document",
        true,
        false,
    ))
}
const PAGE_CONTEXT_REMOVE: &str = r####"Remove the context stored for a source

Usage: ob context remove <obi> <source>

Remove the context object stored for one source of a document. To change a
member, store the whole object again with ob context set. A stored record
is removed whatever the document now holds, so a record ob context list
marks stale is removed the same way.

When nothing is stored, ob reads the document. For a source it has, the
record is already absent: ob says so and exits 0, so a script that removes
what it stored can run twice. A document ob cannot read, or a source key
it does not have, is an error (exit 2), and the key gets the close key or
the list, as ob context set gives them.

Arguments:
  <obi>       The document: a path or a URL, as ob context list shows it
  <source>    The source's key in the document

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Remove what is stored for one source
  ob context remove tasks.obi.json httpApi

Exit status:
  0    removed, or already absent
  1    nothing is stored, and no OBI is published at the origin given as
       <obi>
  2    bad arguments; or nothing is stored, and <obi> cannot be read or
       has no source <source>
  3    refused: nothing is stored, and <obi> declares a version outside
       the 0.2 line
  See 'ob help exit-codes'."####;

pub(super) fn cmd_kind() -> Command {
    leaf(
        "kind",
        "See which kinds this ob supports, or describe one",
        PAGE_KIND,
        "ob kind [options] [<kind>]",
    )
    .arg(positional(
        "kind",
        "An exact kind, such as example.openapi@1; without one, ob lists the kinds it supports",
        false,
        false,
    ))
    .arg(format(&["text", "json"]))
}
const PAGE_KIND: &str = r####"See which kinds this ob supports, or describe one

Usage: ob kind [options] [<kind>]

With no kind, list the kinds this ob supports and the operations it
supports each for. Given a kind, describe it: what it reads, what its
check, its pull and a call under it do, the schemas of its data, and the
provider ob would use for each job.

A kind is the exact string a source carries to say how its data and its
bindings' data are read. Kinds are compared whole: example.openapi@1 and
example.openapi@2 are unrelated kinds, and so are two strings that differ
only in case. Support is per exact kind and per operation, built in or
through a delegate: check (ob source add), pull (ob source pull) and
invoke (ob invoke) are supported separately, so ob may support a kind for
invoke and not for pull (ob help interfaces says where the names come
from). ob kind reports what this installation can do with a kind; it
never judges a document, which may use any kind.

This ob has one kind built in, example.openapi@1, for OpenAPI 3.1
documents and the HTTP APIs they describe. It is a preview: how its
operations take input, report error responses and use credentials may
change. Other kinds come through delegates (ob delegate --help).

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
their targets; the operations the provider supports it for, and for each
what it does, in one sentence, ending (executes nothing on this machine)
or (executes what its data names): its check (ob source add asks before
a check that executes), its pull (ob source pull asks before a pull that
executes) and a call under it (ob invoke asks before a call that
executes); then its source-data schema and its binding-data schema,
which ob source add prompts from and ob validate --kinds checks against.
An agent fills them as it fills any JSON Schema. The built-in
example.openapi@1 says (built in, preview), what may change, how an
operation's input maps onto a request (a single path parameter is the
input itself; several parameters and a body form one object) and how
responses map onto its output (declared error statuses are outputs).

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
  <kind>    An exact kind, such as example.openapi@1; without one, ob
            lists the kinds it supports

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every kind this ob supports, and for what
  ob kind

  # The built-in kind (a preview): what it reads, does and stores
  ob kind example.openapi@1

  # Its source-data schema, which ob source add prompts from
  ob kind example.openapi@1 -F json | jq .sourceData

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
bindings of a kind ob invokes built in. The built-in example.openapi@1
carries one value each way per call, so an HTTP API it describes can serve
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
(ob kind, ob source add, ob validate --kinds) ask both. Each question has
5 seconds: a delegate that has not answered by then is skipped as could
not be asked, with a warning naming the cause, and ob goes on without it.
An answer that is not what its operation returns is named by where it
fails that operation's output schema, as ob validate names a failing
value.

ob keeps registrations, with its copy of each delegate's OBI, under its
per-user config directory. Registrations others could write are refused,
as stored context is (ob context --help). OB_CONFIG_DIR points ob at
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
                warning; ob kind <kind> says so when its preference would
                have ranked it above the provider chosen.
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

Stored context and ob invoke --context never go to a delegate: they are
for ob's own calls only, because the interfaces forbid choosing a
secret's recipient by delegate preference or registration. A delegate
acquires its own context. If it asks, ob names the delegate and the
source it asks about and, at a terminal, sends what you enter for that
attempt only; otherwise it refuses (exit 3). In CI, configure the
delegate's own context. A delegate that pulls receives the whole
document, every source's data included.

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
    .arg(positional(
        "delegate-obi",
        "The delegate's OBI: a path, - for standard input, or a URL (ob help documents)",
        true,
        false,
    ))
    .arg(
        choice(
            "job",
            "A job to register it for: pull or invoke (required, repeatable)",
            &["pull", "invoke"],
        )
        .required(true)
        .action(ArgAction::Append),
    )
    .arg(repeated("preference", "Its preference for a job (repeatable)").value_name("JOB=NUMBER"))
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
    .arg(positional(
        "id",
        "The registration's ID, as ob delegate list shows it",
        true,
        false,
    ))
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
