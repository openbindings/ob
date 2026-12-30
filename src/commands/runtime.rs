// The pages of `ob runtime`.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_runtime()]
}

fn cmd_runtime() -> Command {
    group(
        "runtime",
        "Register interfaces by name (preview)",
        PAGE_RUNTIME,
        "ob runtime <command> [options]",
    )
    .subcommand(cmd_register())
    .subcommand(cmd_list())
    .subcommand(cmd_show())
    .subcommand(cmd_describe())
    .subcommand(cmd_remove())
    .subcommand(cmd_expose())
    .subcommand(cmd_unexpose())
    .subcommand(cmd_restore())
    .subcommand(cmd_update())
    .subcommand(cmd_call())
    .subcommand(cmd_validate_document())
}
const PAGE_RUNTIME: &str = r####"Register interfaces by name (preview)

Usage: ob runtime <command> [options]

A registered interface is an OBI that ob keeps under a name you choose.
Commands that read an OBI then take interface:<name> in its place, from
any directory, and use what was registered even after the original file or
page changes. For ob describe, use ob runtime describe. ob runtime update
puts a new version in place after a review.

Use the default context profile (OB_PROFILE unset or set to default)
to change a registration, manage its context or call a registered
interface, including through its commands. This also applies to calls
to interface:runtime. Profiles share the list of registrations.

A registered interface has no command until you give it one. ob runtime
expose puts all its operations below a path you choose, or one operation
at the path itself. ob --help then lists the path, and --help after it
shows what it takes. ob runtime describe prints an OBI of these commands,
for programs and people that call them on this computer.

ob keeps an exact copy of the document. What you store for
interface:<name> with ob context set, or at a prompt during a call,
belongs to that registration alone. Commands that change a document refuse
interface:<name>. A file whose own name starts with interface: is
./interface:<name>.

interface:runtime is an OBI for programs that do this: its operations
register, list, remove and restore interfaces, give and take their
commands, and check a document. ob invoke calls them, and
ob show interface:runtime lists them. ob runtime list, show, remove and
unexpose call them too.

These commands, and the interface: form, are a preview and may change
before the next release.

Commands:
  register   Register an interface
  list       List the registered interfaces
  show       Show what ob knows of a registered interface
  describe   Print an OBI of a registered interface's commands
  remove     Remove a registered interface and what is stored for it
  expose     Give a registered interface a command
  unexpose   Take a command away from a registered interface
  restore    Bring back an interface that comes with ob
  update     Replace a registered interface's document after a review

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob runtime <command> --help' for details."####;

fn cmd_register() -> Command {
    page(
        "register",
        "Register an interface",
        PAGE_REGISTER,
        "ob runtime register [options] <name> <obi>",
    )
    .arg(positional("name", true, false))
    .arg(positional("obi", true, false))
    .arg(text("at").value_name("path"))
    .arg(boolean("reuse"))
    .arg(boolean("no-input"))
    .arg(format(&["text", "json"]))
}
const PAGE_REGISTER: &str = r####"Register an interface

Usage: ob runtime register [options] <name> <obi>

Keep an exact copy of an OBI under a name, and print interface:<name>,
which stands for it in other commands. The OBI must be conformant, as it
must be for ob invoke. Registering calls nothing, and makes no command
unless you ask for one with --at.

A name is up to 64 lowercase letters, digits and hyphens, and starts with
a letter. A name that is taken is refused: ob runtime update gives that
interface another document, and shows what changes, such as the addresses
it calls. Removing it and registering its file again shows no such change.

ob records where the document came from: the file's absolute path, or the
URL without its credentials, query and fragment. A document from standard
input, a pipe or a device has an unknown origin. What the document calls
itself is its own claim, which ob repeats and does not confirm.

It warns, as ob validate does, when the data of a source or binding fails
the check of a kind built into this ob.

Arguments:
  <name>    The name to register it under
  <obi>     Its OBI: a path, - for standard input, a URL, or another
            registered interface (ob help documents)

Options:
      --at <path>          Also give it commands below this path, as ob
                           runtime expose does
      --reuse              Take a path that saved calls may still use for
                           something else, without a question
      --no-input           Ask nothing, even at a terminal
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Keep an OBI under a name, then call it
  ob runtime register tasks tasks.obi.json
  ob invoke interface:tasks getTask --input '{"id":"t_1"}'

  # One that a service publishes, with its operations below ob tasks
  ob runtime register tasks https://tasks.example.com --at tasks

Exit status:
  0    registered
  1    no OBI is published at the URL given
  2    bad arguments, a file that does not exist, or a document ob cannot
       read
  3    refused, nothing registered: the name or the path is taken, or a
       call saved for another interface could now reach this one
       (ERR_REGISTERED_INTERFACE), or the OBI declares another
       OpenBindings line (ERR_UNSUPPORTED_VERSION), does not conform
       (ERR_DOCUMENT_NON_CONFORMANT), or its conformance is undetermined
       (ERR_DOCUMENT_UNDETERMINED)
  See 'ob help exit-codes'."####;

fn cmd_list() -> Command {
    page(
        "list",
        "List the registered interfaces",
        PAGE_LIST,
        "ob runtime list [options]",
    )
    .arg(format(&["text", "json"]))
}
const PAGE_LIST: &str = r####"List the registered interfaces

Usage: ob runtime list [options]

List each interface's name, what its document calls itself, the paths of
its commands, where the document came from, and when it was registered. A
registration ob cannot read is named in a warning, and the others are
listed.

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every registered interface
  ob runtime list

  # Their names, for a script
  ob runtime list -F json | jq -r '.interfaces[].name'

Exit status:
  0    listed, including when nothing is registered
  2    bad arguments, or ob cannot read its directory of registered
       interfaces
  See 'ob help exit-codes'."####;

fn cmd_show() -> Command {
    page(
        "show",
        "Show what ob knows of a registered interface",
        PAGE_SHOW,
        "ob runtime show [options] <name>",
    )
    .arg(positional("name", true, false))
    .arg(format(&["text", "json"]))
}
const PAGE_SHOW: &str = r####"Show what ob knows of a registered interface

Usage: ob runtime show [options] <name>

Show the facts of one registration: what the document calls itself, where
it came from, the SHA-256 digest of its exact bytes, when it was
registered and last updated, the registration's ID, and its commands. ob
checks the copy it keeps against the digest.

To see the document itself, run ob show interface:<name>. To check
whether ob can use its sources and bindings, run
ob validate interface:<name> --kinds.

Arguments:
  <name>    The registered interface's name, as ob runtime list shows it

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # What was registered, and from where
  ob runtime show tasks

Exit status:
  0    shown
  2    bad arguments, no such interface, or a registration ob cannot read
  See 'ob help exit-codes'."####;

fn cmd_describe() -> Command {
    page(
        "describe",
        "Print an OBI of a registered interface's commands",
        PAGE_DESCRIBE,
        "ob runtime describe <name>",
    )
    .arg(positional("name", true, false))
}
const PAGE_DESCRIBE: &str = r####"Print an OBI of a registered interface's commands

Usage: ob runtime describe <name>

Print an OBI that says how to call the commands a registered interface has
in ob now. Its operations are that interface's, with their inputs and
outputs, and each is bound to its command. A caller needs this OBI and an
ob that has the commands, and nothing of the registered document, the
service's address or your sign-in. It calls and saves nothing.

It names each command by the operation's exact key. So a caller that has
an older OBI reaches the same operation after others are added, or is told
that there is no such command.

Schemas are copied whole, so an example, a note or an x- member inside one
is told too. When a call fails, the caller sees what the command writes on
standard error. That can name the address of the service, the binding and
the registered interface. Whoever has your account here could look these
up. If you offer the commands to others in another way, that text goes to
them as well. When a call succeeds or is stopped, ob does not show that
text, warnings included.

A warning names what callers are not told, such as an operation that ob
cannot call, or a member that is not OpenBindings' own. Where an operation
requires an input, a call without one is refused before it starts anything.
So is one that is too large for the binding. Up to 5,000 values and 200 KB
arrived in the forms tested. Very long numbers reach the limit sooner: a
list of 2,000 64-bit IDs arrived, and one of 3,000 did not.

Arguments:
  <name>    The registered interface's name, as ob runtime list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Give a program the commands of a registered interface
  ob runtime describe tasks > tasks-commands.obi.json
  ob invoke tasks-commands.obi.json getTask --input '{"id":"t_1"}'

Exit status:
  0    printed
  2    bad arguments, no such interface, one without a command, or one
       whose commands ob cannot describe
  See 'ob help exit-codes'."####;

fn cmd_remove() -> Command {
    page(
        "remove",
        "Remove a registered interface and what is stored for it",
        PAGE_REMOVE,
        "ob runtime remove <name>",
    )
    .arg(positional("name", true, false))
}
const PAGE_REMOVE: &str = r####"Remove a registered interface and what is stored for it

Usage: ob runtime remove <name>

Remove a registered interface: ob's copy of its document, its commands,
and the context stored for interface:<name>, sign-ins included. The file
or page it came from stays as it is. A name that no registered interface
has is already absent: ob says so and exits 0, so a script can run twice.

Arguments:
  <name>    The registered interface's name, as ob runtime list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Remove one interface
  ob runtime remove tasks

Exit status:
  0    removed, or already absent
  2    bad arguments, or something could not be read or removed
  See 'ob help exit-codes'."####;

fn cmd_expose() -> Command {
    page(
        "expose",
        "Give a registered interface a command",
        PAGE_EXPOSE,
        "ob runtime expose [options] <name> [<operation>] --at <path>",
    )
    .arg(positional("name", true, false))
    .arg(positional("operation", false, false))
    .arg(text("at").value_name("path").required(true))
    .arg(boolean("reuse"))
    .arg(boolean("no-input"))
    .arg(format(&["text", "json"]))
}
const PAGE_EXPOSE: &str = r####"Give a registered interface a command

Usage: ob runtime expose [options] <name> [<operation>] --at <path>

Put every operation of a registered interface below a path, or one
operation at the path itself. ob then has a command for each, with
options for members of the operation's input, and calls it as ob invoke
does. An interface can have several paths, and none of them affects
another. This command itself calls nothing.

A path is up to 8 words, given as one argument. Each has lowercase
letters, digits and hyphens, and starts with a letter. ob refuses one that
starts with a command of ob, and one that equals, begins or continues the
path of another command. A path that an interface has stays its own when
a later ob gains a command of that name. Only where it starts with
describe, ob describe stops until ob runtime unexpose frees the word.

At a terminal, ob asks for each required option that is left out, before it
calls anything. Without one, or with --no-input, it refuses the command.

ob's own options, such as --timeout, go before the path. For one operation
ob saves the key, so another never takes its place. Below a path for all of
them, a changed interface may give a spelled name to another operation. A
script is safe from that with --exact before the name, which takes only a
key or an alias: ob tasks --exact getTask. The path of one operation carries
no name, and another interface may have the same key. There only the
question below stands between an old call and another operation.

A script or an OBI may still call a path that an interface gave up. If
such a call could now reach something else, ob asks first, and without a
terminal it refuses unless you give --reuse. An interface that comes back
is no such case, unless a name leads to another operation now. ob knows only
of paths given up here: it cannot ask about a call that comes from another
computer, or once its directory of registered interfaces was deleted.

A command gives nobody a permission, and an operation without one can
still be called with ob invoke interface:<name> <operation>.

Arguments:
  <name>         The registered interface's name, as ob runtime list shows it
  <operation>    The one operation to put at the path, by its key or an
                 alias. Without it, all of them go below the path

Options:
      --at <path>          The words after ob, such as tasks or "notes check"
      --reuse              Take a path that saved calls may still use for
                           something else, without a question
      --no-input           Ask nothing, even at a terminal
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every operation of a registered interface, such as ob tasks get-task
  ob runtime expose tasks --at tasks

  # One operation, as ob get-task
  ob runtime expose tasks getTask --at get-task

Exit status:
  0    the command is there, also when it was before
  2    bad arguments, no such interface or operation, or a registration ob
       cannot read
  3    refused, nothing changed: the path is ob's own or overlaps another,
       or a saved call could now reach something else
       (ERR_REGISTERED_INTERFACE)
  See 'ob help exit-codes'."####;

fn cmd_unexpose() -> Command {
    page(
        "unexpose",
        "Take a command away from a registered interface",
        PAGE_UNEXPOSE,
        "ob runtime unexpose <name> --at <path>",
    )
    .arg(positional("name", true, false))
    .arg(text("at").value_name("path").required(true))
}
const PAGE_UNEXPOSE: &str = r####"Take a command away from a registered interface

Usage: ob runtime unexpose <name> --at <path>

Remove one path of a registered interface. Its other commands, its
registration and what is stored for it stay. A path it does not have is
already absent: ob says so and exits 0, so a script can run twice.

Arguments:
  <name>    The registered interface's name, as ob runtime list shows it

Options:
      --at <path>    The path, as ob runtime show gives it
  -h, --help         Print help (see a summary with '-h')

Examples:
  # Remove ob get-task, and keep the interface registered
  ob runtime unexpose tasks --at get-task

Exit status:
  0    removed, or already absent
  2    bad arguments, no such interface, or a registration ob cannot read
  See 'ob help exit-codes'."####;

fn cmd_restore() -> Command {
    page(
        "restore",
        "Bring back an interface that comes with ob",
        PAGE_RESTORE,
        "ob runtime restore [options] <name>",
    )
    .arg(positional("name", true, false))
    .arg(text("at").value_name("path"))
    .arg(boolean("yes"))
    .arg(boolean("reuse"))
    .arg(boolean("no-input"))
    .arg(format(&["text", "json"]))
}
const PAGE_RESTORE: &str = r####"Bring back an interface that comes with ob

Usage: ob runtime restore [options] <name>

Register a bundled interface, one that comes inside ob, as it came, with
the commands it starts with. This needs no network and works when ob's
record of that interface, or of any other, is damaged. Once registered, it
is an interface like any other: that it comes with ob gives it no
permission. ob comes with one, as an example: documents, below ob docs.

Where ob still has the record of the interface, what is stored for it
stays, and so do other commands you gave it. Where the record is gone, or
too damaged to say which one it was, this is a new registration: ob uses
no sign-in stored before, and says so where one may be left. ob context
set stores it again. ob keeps a damaged file beside the new one. If the
saved document is whole and this ob comes with another version, ob says
what differs and replaces it only after a yes.

Every other registered interface stays as it is. If one of them has the
name or a command that this one starts with, ob refuses and changes
nothing. --at gives this one a command at another path.

Arguments:
  <name>    The name of an interface that comes with ob

Options:
      --at <path>          Give it commands below this path, and not the
                           ones it starts with
      --yes                Replace a whole document with another version
      --reuse              Take a path that saved calls may still use for
                           something else, without a question
      --no-input           Ask nothing, even at a terminal
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Add it, or bring it back
  ob runtime restore documents

  # With its operations below ob papers
  ob runtime restore documents --at papers

Exit status:
  0    restored
  2    bad arguments, no such interface comes with ob, or ob cannot open
       or read a file it needs, and then nothing is changed
  3    refused, nothing changed: its name or a command it starts with
       belongs to another interface, a call saved for another could now
       reach this one, or the saved document is whole and another version
       (ERR_REGISTERED_INTERFACE)
  See 'ob help exit-codes'."####;

fn cmd_update() -> Command {
    page(
        "update",
        "Replace a registered interface's document after a review",
        PAGE_UPDATE,
        "ob runtime update [options] <name> [<obi>]",
    )
    .arg(positional("name", true, false))
    .arg(positional("obi", false, false))
    .arg(text("accept").value_name("digest"))
    .arg(boolean("no-input"))
    .arg(format(&["text", "json"]))
}
const PAGE_UPDATE: &str = r####"Replace a registered interface's document after a review

Usage: ob runtime update [options] <name> [<obi>]

Read a registered interface's document again, say what the new version
changes, and put it in place after a yes. The review names where it comes
from, commands that now do something else, programs and addresses it did
not use, what happens to each sign-in, commands that come and go, and
inputs and outputs that differ. It calls nothing.

A command that is called in another way comes first, with each member of
its binding that differs, before and now.

At a terminal ob asks. Anywhere else it changes nothing, exits 3 and gives
the digest of this one change, which --accept takes. It no longer fits if
the document, the registration, a sign-in or a program changes in between, so
that the review would say something else.

The name and the command paths stay. Of what is stored for a source, each
key goes on where the new version sends it to the same server for the same
sign-in. It is not used where it would newly be sent in an address, where
people sign in for it at another address, or where ob cannot tell. The
review says which, and you give that one again. A login you chose stays
too, for the source or for one operation. Where it is no longer offered, a
call stops and asks, and no other login takes its place. For a source that
is gone or has another kind all is deleted. A yes is no approval of a
call: what a command asked before, it asks again. ob keeps no earlier
version: ob show interface:<name> -F json prints the one you have.

Arguments:
  <name>    The registered interface's name, as ob runtime list shows it
  <obi>     The new document: a path, - for standard input, a URL, or
            another registered interface (ob help documents). Without it,
            ob reads the place it was registered from

Options:
      --accept <digest>    Make the change with this digest, without a
                           question
      --no-input           Ask nothing, even at a terminal
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Read it again from where it was registered, and ask
  ob runtime update tasks

  # Take another file, with the whole digest that the review gave
  ob runtime update tasks new.obi.json --accept sha256:1f0c...

Exit status:
  0    updated, or nothing differs
  1    no OBI is published at the URL
  2    bad arguments, no such interface, a document ob cannot read, or no
       place to read it from again
  3    refused, nothing changed: nobody said yes, --accept is for another
       change, or the registration was changed meanwhile
       (ERR_REGISTERED_INTERFACE), or the OBI declares another
       OpenBindings line (ERR_UNSUPPORTED_VERSION), does not conform
       (ERR_DOCUMENT_NON_CONFORMANT), or its conformance is undetermined
       (ERR_DOCUMENT_UNDETERMINED)
  See 'ob help exit-codes'."####;

/// For the bindings of interface:runtime, so no list names it.
fn cmd_call() -> Command {
    page(
        "call",
        "Answer an operation of interface:runtime, for a program",
        PAGE_CALL,
        "ob runtime call <operation>",
    )
    .arg(positional("operation", true, false))
    .hide(true)
}
const PAGE_CALL: &str = r####"Answer an operation of interface:runtime, for a program

Usage: ob runtime call <operation>

interface:runtime is the OBI for managing ob's registered interfaces. It
is part of ob, and is there whatever has happened to ob's files. ob invoke
calls its operations, and each call runs this command, which reads the
operation's input from standard input and prints its output, each as one
JSON value.

A change that ob refuses is an output too: its outcome is refused, and
problems says why. ob show interface:runtime lists the operations, and
ob show interface:runtime <operation> describes one.

Arguments:
  <operation>    The operation's name, as interface:runtime has it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # The registered interfaces
  ob runtime call listInterfaces

  # The same operation through its OBI
  ob invoke interface:runtime listInterfaces

Exit status:
  0    answered, also when the answer is that nothing was changed
  2    bad arguments, input the operation cannot take, or ob cannot use its
       directory of registered interfaces
  See 'ob help exit-codes'."####;

/// For programs, and for bindings above all: a person has ob validate, so no
/// list names this one.
fn cmd_validate_document() -> Command {
    page(
        "validate-document",
        "Check the OBI on standard input, for a program",
        PAGE_VALIDATE_DOCUMENT,
        "ob runtime validate-document",
    )
    .hide(true)
}
const PAGE_VALIDATE_DOCUMENT: &str = r####"Check the OBI on standard input, for a program

Usage: ob runtime validate-document

Read one OBI from standard input, make the check of ob validate, and print
the answer as one JSON object: its conclusion, the specification applied,
what was found of each rule, and the findings. For a conformant OBI it
also counts the example values and the data of sources and bindings that
fail their checks, and lists the external schemas. It opens nothing but
its input and prints no warnings.

An OBI of another OpenBindings line is not checked, which is an answer
too: its conclusion is not-checked, and problems says why.

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # The conclusion alone
  ob runtime validate-document < tasks.obi.json | jq -r .conclusion

Exit status:
  0    conformant
  1    non-conformant
  2    bad arguments, or standard input cannot be read
  3    not checked: the OBI declares another OpenBindings line
  4    no verdict: conformance is undetermined
  See 'ob help exit-codes'."####;
