// Help pages and arguments, edited by hand; docs/rust-command-surface.md says how.
use super::*;

pub(super) fn commands() -> Vec<Command> {
    vec![cmd_list(), cmd_shortcut()]
}

fn cmd_list() -> Command {
    page(
        "list",
        "List the interfaces in this folder, and your shortcuts",
        PAGE_LIST,
        "ob list [options] [<folder>]",
    )
    .arg(positional("folder", false, false))
    .arg(format(&["text", "json"]))
}
const PAGE_LIST: &str = r####"List the interfaces in this folder, and your shortcuts

Usage: ob list [options] [<folder>]

List what you can use from here. The first part has the interfaces that lie
in this folder, by the names of their files. The second has every shortcut,
with the file or the address that it stands for. Each part is complete, so an
interface here that has a shortcut is in both. With a folder, ob lists the
interfaces in that one, and no shortcuts.

TITLE is the name that the author wrote in the document. It is only shown: to
use an interface, type its file or its shortcut.

In the folder ob looks at the files whose names end in .json, and lists those
with a member "openbindings" whose value is a version, such as "0.2.0". It
does not look into folders below. One that breaks a rule is listed as invalid,
with the first such rule; ob validate says more. One of another OpenBindings
version is listed with that version. A shortcut can stand for a file of any
name, and stays in the list when its file is missing.

ob list reads files on this disk and nothing else. It contacts no address,
calls nothing, and does not open pipes, devices, or files that a service such
as iCloud keeps online. It cannot tell a network folder that this computer
shows as a disk or a folder of its own from one that is. A file larger than
72 MiB is not looked at either, and ob list says so.

Arguments:
  <folder>    The folder to list, in place of this one

Options:
  -F, --format <format>    Output format: text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # What can be used from here
  ob list

  # The interfaces in another folder
  ob list ~/shop

  # The words of your shortcuts, for a script
  ob list -F json | jq -r '.shortcuts[].word'

Exit status:
  0    listed, including when there is nothing to list
  2    bad arguments, a folder that ob cannot read, or shortcuts that it
       cannot read (ERR_SHORTCUT)
  See 'ob help exit-codes'."####;

fn cmd_shortcut() -> Command {
    group(
        "shortcut",
        "Give a file or an address a word of your own",
        PAGE_SHORTCUT,
        "ob shortcut <command> [options]",
    )
    .subcommand(cmd_add())
    .subcommand(cmd_remove())
}
const PAGE_SHORTCUT: &str = r####"Give a file or an address a word of your own

Usage: ob shortcut <command> [options]

A shortcut is a word that stands for an interface's file or address. With one
for ./tasks.obi.json, ob tasks list-tasks is the call ob tasks.obi.json
list-tasks, from any folder: the same request, output, exit status and stored
sign-in.

The word also works wherever a command reads an interface, as in ob validate
tasks. There a file with that name in this folder goes first.

ob saves the word and the full path or address, and nothing of the document.
It reads the document where it is, each time. So an edit counts at the next
call, and removing a shortcut changes neither the file nor a sign-in.

ob list shows your shortcuts.

Commands:
  add       Add a shortcut
  remove    Remove a shortcut

Options:
  -h, --help    Print help (see a summary with '-h')

Run 'ob shortcut <command> --help' for details."####;

fn cmd_add() -> Command {
    page(
        "add",
        "Add a shortcut",
        PAGE_ADD,
        "ob shortcut add <word> <obi>",
    )
    .arg(positional("word", true, false))
    .arg(positional("obi", true, false))
}
const PAGE_ADD: &str = r####"Add a shortcut

Usage: ob shortcut add <word> <obi>

Let a word stand for an interface's file or address. ob <word> then does from
any folder what ob <obi> does here.

A word is up to 64 lowercase letters, digits and hyphens, and starts with a
letter. It can be no command of ob, no word that ob keeps for itself, no help
topic, and not the first word of a command that you gave to a registered
interface. A word that already stands for something else is refused: ob says
for what, and how to free it.

ob saves the full path of a file. It keeps a link in that path, so a shortcut
follows a link that you point elsewhere, as the path itself does. If you move
the file, remove the shortcut and add it again.

A shortcut in place of <obi> gives the new word the same path or address.

The file must exist and be an interface. ob also reads an address once and
says what it found. If it cannot reach the address, it saves the shortcut all
the same and says that it did not look.

ob saves an address as you give it, with its query. If the query holds a
secret, that secret is then in ob's own folder, where only you can read it. ob
list does not show it.

Arguments:
  <word>    The word to type after ob
  <obi>     The interface: a path, or an http or https URL

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Use a file from any folder
  ob shortcut add tasks ./tasks.obi.json
  ob tasks list-tasks

  # The same for an address
  ob shortcut add weather https://api.example.com

Exit status:
  0    added, or already there
  1    no OBI is published at the URL given
  2    bad arguments, a word that no shortcut can have, a file that does not
       exist, a document ob cannot read, or shortcuts that ob cannot read or
       save (ERR_SHORTCUT)
  3    refused, nothing saved: the word stands for something else
       (ERR_SHORTCUT), or the OBI declares another OpenBindings line
       (ERR_UNSUPPORTED_VERSION), does not conform
       (ERR_DOCUMENT_NON_CONFORMANT), or is past a limit of ob
       (ERR_DOCUMENT_UNDETERMINED)
  See 'ob help exit-codes'."####;

fn cmd_remove() -> Command {
    page(
        "remove",
        "Remove a shortcut",
        PAGE_REMOVE,
        "ob shortcut remove <word>",
    )
    .arg(positional("word", true, false))
}
const PAGE_REMOVE: &str = r####"Remove a shortcut

Usage: ob shortcut remove <word>

Remove a shortcut. The file or the address that it stood for stays as it is,
and so does a sign-in stored for it. A word that is no shortcut is already
absent: ob says so and exits 0, so a script can run twice.

Arguments:
  <word>    The word, as ob list shows it

Options:
  -h, --help    Print help (see a summary with '-h')

Examples:
  # Free the word tasks
  ob shortcut remove tasks

Exit status:
  0    removed, or already absent
  2    bad arguments, or shortcuts that ob cannot read or save
       (ERR_SHORTCUT)
  See 'ob help exit-codes'."####;
