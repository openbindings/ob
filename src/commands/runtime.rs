// The pages of `ob runtime`.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_runtime()]
}

fn cmd_runtime() -> Command {
    group(
        "runtime",
        "Register applications by name (preview)",
        PAGE_RUNTIME,
        "ob runtime <command> [options]",
    )
    .subcommand(cmd_register())
    .subcommand(cmd_list())
    .subcommand(cmd_show())
    .subcommand(cmd_remove())
}
const PAGE_RUNTIME: &str = r####"Register applications by name (preview)

Usage: ob runtime <command> [options]

An application is an OBI that ob keeps under a name you choose. Every
command that reads an OBI then takes app:<name> in its place, from any
directory, and calls what was registered even after the original file or
page changes.

ob keeps an exact copy of the document. What you store for app:<name>
with ob context set, or at a prompt during a call, belongs to that
registration alone. Commands that change a document refuse app:<name>.
A file whose own name starts with app: is ./app:<name>.

These commands, and the app: form, are a preview and may change before
the next release.

Commands:
  register   Register an application
  list       List the registered applications
  show       Show what ob knows of an application
  remove     Remove an application and what is stored for it

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob runtime <command> --help' for details."####;

fn cmd_register() -> Command {
    page(
        "register",
        "Register an application",
        PAGE_REGISTER,
        "ob runtime register [options] <name> <obi>",
    )
    .arg(positional("name", true, false))
    .arg(positional("obi", true, false))
    .arg(format(&["text", "json"]))
}
const PAGE_REGISTER: &str = r####"Register an application

Usage: ob runtime register [options] <name> <obi>

Keep an exact copy of an OBI under a name, and print app:<name>, which
stands for it in other commands. The OBI must be conformant, as it must
be for ob invoke. Registering calls nothing.

A name is up to 64 lowercase letters, digits and hyphens, and starts with
a letter. A word ob uses itself is refused, and so is a name that is
taken: remove that application first to replace it, which also removes
what is stored for it.

ob records where the document came from: the file's absolute path, or the
URL without its credentials, query and fragment. A document from standard
input, a pipe or a device has an unknown origin. What the document calls
itself is its own claim, which ob repeats and does not confirm.

It warns, as ob validate does, when the data of a source or binding fails
the check of a kind built into this ob.

Arguments:
  <name>    The name to call the application by
  <obi>     Its OBI: a path, - for standard input, a URL, or another
            registered application (ob help documents)

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Keep an OBI under a name, then call it
  ob runtime register tasks tasks.obi.json
  ob invoke app:tasks getTask --input '{"id":"t_1"}'

  # One that a service publishes
  ob runtime register tasks https://tasks.example.com

Exit status:
  0    registered
  1    no OBI is published at the URL given
  2    bad arguments, a file that does not exist, or a document ob cannot
       read
  3    refused, nothing registered: the name is taken (ERR_APPLICATION),
       or the OBI declares another OpenBindings line
       (ERR_UNSUPPORTED_VERSION), does not conform
       (ERR_DOCUMENT_NON_CONFORMANT), or its conformance is undetermined
       (ERR_DOCUMENT_UNDETERMINED)
  See 'ob help exit-codes'."####;

fn cmd_list() -> Command {
    page(
        "list",
        "List the registered applications",
        PAGE_LIST,
        "ob runtime list [options]",
    )
    .arg(format(&["text", "json"]))
}
const PAGE_LIST: &str = r####"List the registered applications

Usage: ob runtime list [options]

List each application's name, what its document calls itself, where the
document came from, and when it was registered. A registration ob cannot
read is named in a warning, and the others are listed.

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # Every application
  ob runtime list

  # Their names, for a script
  ob runtime list -F json | jq -r '.applications[].name'

Exit status:
  0    listed, including when nothing is registered
  2    bad arguments, or ob cannot read its directory of applications
  See 'ob help exit-codes'."####;

fn cmd_show() -> Command {
    page(
        "show",
        "Show what ob knows of an application",
        PAGE_SHOW,
        "ob runtime show [options] <name>",
    )
    .arg(positional("name", true, false))
    .arg(format(&["text", "json"]))
}
const PAGE_SHOW: &str = r####"Show what ob knows of an application

Usage: ob runtime show [options] <name>

Show the facts of one registration: what the document calls itself, where
it came from, the SHA-256 digest of its exact bytes, when it was
registered, and the registration's ID. ob checks the copy it keeps
against the digest.

To see the document itself, run ob show app:<name>. To check whether ob
can use its sources and bindings, run ob validate app:<name> --kinds.

Arguments:
  <name>    The application's name, as ob runtime list shows it

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # What was registered, and from where
  ob runtime show tasks

Exit status:
  0    shown
  2    bad arguments, no such application, or a registration ob cannot
       read
  See 'ob help exit-codes'."####;

fn cmd_remove() -> Command {
    page(
        "remove",
        "Remove an application and what is stored for it",
        PAGE_REMOVE,
        "ob runtime remove <name>",
    )
    .arg(positional("name", true, false))
}
const PAGE_REMOVE: &str = r####"Remove an application and what is stored for it

Usage: ob runtime remove <name>

Remove an application: ob's copy of its document, and the context stored
for app:<name>, sign-ins included. The file or page it came from stays as
it is. A name that no application has is already absent: ob says so and
exits 0, so a script can run twice.

Arguments:
  <name>    The application's name, as ob runtime list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Remove one application
  ob runtime remove tasks

Exit status:
  0    removed, or already absent
  2    bad arguments, or something could not be removed
  See 'ob help exit-codes'."####;
