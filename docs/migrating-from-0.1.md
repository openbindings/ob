# Moving from ob 0.1 to 0.2

ob 0.2 is a new program with new commands and a new document format. It reads
no 0.1 document, setting or credential, converts nothing, and leaves your 0.1
files as they are. You move by making a new document from your API description,
beside the old one. You can keep both programs and go back at any time.

ob 0.2 is not released. You build it from source, and details can still
change. There is no need to move a working 0.1 project now.

The examples were run on macOS on Apple silicon with the 0.1.0 release and a
0.2 build. The commands are for a macOS or Linux shell.

## Check whether 0.2 covers your work

| If you use 0.1 for | In 0.2 |
| --- | --- |
| HTTP APIs described with OpenAPI 3.x | Works, as a preview. Swagger 2.0 works too. |
| Command-line programs described with Usage | Works, as a preview. 0.2 reads Usage 7.7 files, and you write the operations and bindings yourself. See [Calling a command-line program with ob](command-line-programs.md). |
| Operation graph sources | 0.2 cannot run a 0.1 graph source directly. Rewrite the graph as a binding in a new 0.2 document. See the [operation graph preview](operation-graphs.md) for examples of `local.operation-graph.r1`. |
| MCP servers | Works as a preview, for a server at an address and for one that is a program. 0.2 does not sign in to one yet. On Windows it does not start `npx` and other scripts of the shell. |
| AsyncAPI, gRPC, Connect, GraphQL or Workers RPC | Cannot be called. No built-in support. |
| `ob serve`, `ob mcp`, `ob codegen`, `ob conform`, `ob demo` | No such command. |
| Delegates in `.openbindings/config.json`, `exec:` ones included | 0.2 does not read this file. Review the new provider contract in `ob help delegation` before using `ob provider add`. |
| Headers, cookies, environment values or metadata stored with `ob context set` | No equivalent for arbitrary ones. 0.2 stores what the source's kind asks for, such as credentials and a server choice. |
| Interface documents written as YAML | Interface documents must be JSON. API descriptions can still be YAML. |

If a row you depend on has no equivalent, stay on 0.1 for that work. The two
versions can run side by side, if you [keep their files
apart](#2-install-02-and-keep-its-files-apart).

## What 0.1 left on your machine

| What | Where | What 0.2 does with it |
| --- | --- | --- |
| Interface documents | Wherever you saved them, with `"openbindings": "0.1.0"` inside | Refuses them (exit 3) and does not change them. `ob show <file> -F json` prints one as it is. |
| Project settings | `.openbindings/` in a project folder | Ignores them. |
| Your settings and contexts | `openbindings` in your configuration folder: `~/Library/Application Support` on macOS, `$XDG_CONFIG_HOME` or `~/.config` on Linux, `%AppData%` on Windows | Ignores them. 0.2 uses a separate folder named `ob`, in `$XDG_CONFIG_HOME` or `~/.config` on macOS and Linux and in `%APPDATA%` on Windows. |
| Tokens, API keys and passwords | Your system's credential store, under the service name `openbindings` | Never looks there. On macOS and Linux, 0.2 makes its own entries, under other names. On Windows it keeps files that Windows encrypts for your account. |

## 1. Keep the 0.1 program

Both programs are called `ob`. Before you install anything, save a copy of the
old one under another name, in a folder on your `PATH`. This example uses
`~/bin`.

```sh
mkdir -p ~/bin
cp "$(command -v ob)" ~/bin/ob-0.1
export PATH="$HOME/bin:$PATH"
```

Check that you saved the right one. 0.1 prints its version with `ob info`,
which 0.2 does not have.

```console
$ ob-0.1 info | head -n 1
OpenBindings CLI v0.1.0
```

If you no longer have the 0.1 program, the [v0.1.0
release](https://github.com/openbindings/ob/releases/tag/v0.1.0) still has it.
[`legacy-checksums.txt`](../legacy-checksums.txt) lists the SHA-256 of each
archive.

## 2. Install 0.2 and keep its files apart

**Never run a 0.1 command that writes on a 0.2 document.** 0.2 refuses 0.1
documents, but 0.1 does not refuse 0.2 ones. `sync`, `create -o`, `conform`,
`merge --all`, `operation add`, `rename` and `remove`, and `source add` and
`remove` each rewrote a 0.2 document in our tests and exited 0. All but `source
remove` left a file that 0.2 rejects. Plain `ob-0.1 sync` does it too, while
reporting `0 source(s) synced, 1 skipped`.

To keep the two sets of files apart:

- Put 0.2 documents in a folder of their own, and point 0.1 scripts only at the
  old one. A script that runs `ob sync` on every JSON file in a folder would
  damage a 0.2 document there.
- Call the old program `ob-0.1`. In a new terminal, plain `ob` can be 0.1
  again. `ob --version` works only in 0.2.
- Commit or copy a 0.2 document before you change it, so you can restore it. If
  only `sync` touched it, deleting the `"format": ""` it added to each source
  repairs it.

If `ob --version` already works in this terminal, you have 0.2 and need only the
last block of this step. Otherwise, [Install](getting-started.md#install)
explains how to build it. From the checkout in which you built `ob`:

```sh
cd /path/to/ob
export PATH="$PWD/target/release:$PATH"
```

If you have a [folder with a built `ob`](getting-started.md#from-a-folder-with-a-built-ob)
instead:

```sh
cd /path/to/release-candidate
mkdir -p "$HOME/ob-0.2"
tar -xzf cli/aarch64-apple-darwin/ob-*.tar.gz -C "$HOME/ob-0.2" --strip-components 1
export PATH="$HOME/ob-0.2:$PATH"
```

For this trial, choose a new configuration folder. If the path below already
exists, choose an unused one. These examples use the default profile. Leave
`OB_PROFILE` unset in this terminal. With `OB_CONFIG_DIR` set, programs running
as you can read the context files in that folder. Use only practice data.

```sh
export OB_CONFIG_DIR="$HOME/ob-0.2-trial"
```

This lasts until you close the terminal. Run it again in each new one.
Otherwise 0.2 uses its normal folder, and on macOS and Linux your system's
credential store, and does not find what you stored during the trial.

```console
$ ob --version
ob 0.2.0-alpha.1 (OpenBindings 0.2.0, revision ca72aff)
```

The rest of this page uses the practice service from [Getting
started](getting-started.md#from-an-openapi-description-to-a-call), so you can
try every step before touching your own project. Start the service as that page
says, and wait for its line. If you changed its port there, use your number
wherever this page shows 4010. Then copy `tasks.openapi.json` from the service's
folder into an empty one. There two commands make a 0.1 project. Paste each
command of `ob-0.1` by itself, since it can swallow a line that you paste after
it.

```sh
ob-0.1 init
```

Without `--yes`, the second one asks several questions first:

```sh
ob-0.1 create tasks.openapi.json -o interface.json --yes
```

The steps below put the new document beside the old one to compare them. They
run no 0.1 command that writes.

For your own project, skip those two and put your file's name in place of
`interface.json`.

```console
$ ob-0.1 operation list interface.json
Operations (4)

  createTask  managed  1 binding(s)
    Add a task
  getTask  managed  1 binding(s)
    Show one task
  listTasks  managed  1 binding(s)
    List every task
  whoAmI  managed  1 binding(s)
    Show who is signed in
```

Record what your 0.1 files hold, so you can prove later that nothing changed.
Leave out `config.json` if your project has no `.openbindings` folder.

```console
$ shasum -a 256 interface.json .openbindings/config.json > before.sha256
```

## 3. See the refusal

```console
$ ob validate interface.json
error: interface.json declares OpenBindings 0.1.0, outside the 0.2 line this ob reads, so it is not checked (ERR_UNSUPPORTED_VERSION)
hint: ob does not convert 0.1 documents; make a new one from an OpenAPI description with ob init <new-obi>, then ob source add <new-obi> <key> --from <description> --pull
hint: ob kind lists the source kinds this ob supports; a 0.1 source that fits none of them has no built-in replacement
$ echo $?
3
```

Changing the version number by hand does not help. The fields inside differ
too. For a source that is not OpenAPI, such as a Usage file or an MCP server,
see [what 0.2 covers](#check-whether-02-covers-your-work).

## 4. Make a new document

Start from the API description, not from the 0.1 document. Use a new file name.

```console
$ ob init tasks.obi.json --name Tasks
wrote tasks.obi.json
$ ob source add tasks.obi.json api --from tasks.openapi.json
added source api (local.openapi-3.1.r4, 4 KB)
hint: ob source pull tasks.obi.json api pulls in what it offers
$ ob source pull tasks.obi.json api
api   local.openapi-3.1.r4   read in full
  added       operations/listTasks, bindings/listTasks.api
  added       operations/createTask, bindings/createTask.api
  added       operations/getTask, bindings/getTask.api
  added       operations/whoAmI, bindings/whoAmI.api
  added       schemas/Task
1 new binding of source api needs context according to preflight: whoAmI.api. Supply it with ob context set tasks.obi.json api -
added 4 operations, 1 schema and 4 bindings
$ ob validate tasks.obi.json --kinds
tasks.obi.json: conformant; 1 source and 4 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision ca72aff)
```

If the description has been lost and the 0.1 document embeds it, it is under
`content` in that document's `sources`. Otherwise `location` says where 0.1
read it from.

Anything you wrote by hand in the 0.1 document has to be carried over by hand,
in your editor. That includes your own operations, changed schemas,
descriptions and transforms. The specification's [migration
page](https://github.com/openbindings/spec/blob/ca72aff78afb614333b7109383aa0b5036ae535c/MIGRATING-0.1-TO-0.2.md#from-01)
maps each 0.1 field to its 0.2 form.

For each old calculation, decide whether native placement or selection suffices.
Otherwise bind a separate operation and connect it in a graph. Review access
to every intermediate value. Keep the old document until you have compared
the outputs, errors and actions of each path.

## 5. Compare the operations

```console
$ ob show tasks.obi.json
Tasks, declares OpenBindings 0.2.0

Operations
  listTasks    realized through listTasks.api    List every task
  createTask   realized through createTask.api   Add a task
  getTask      realized through getTask.api      Show one task
  whoAmI       realized through whoAmI.api       Show who is signed in

Sources
  api   local.openapi-3.1.r4   4 bindings

Bindings
  listTasks.api    listTasks    api
  createTask.api   createTask   api
  getTask.api      getTask      api
  whoAmI.api       whoAmI       api

Schemas
  Task   3 references
```

Compare the names with the `ob-0.1 operation list` output above. Two things
commonly differ.

**Names of operations without an `operationId`.** For `GET /pets/{petId}`, 0.1
chose `pets.get` and 0.2 chooses `get_pets_petId`. Operations with an
`operationId` keep it. To let callers go on using an old name, add it to the
operation's `aliases`. You can do that in your editor or with
[`jq`](https://jqlang.org/):

```console
$ jq '.operations.listTasks.aliases = ["tasks.list"]' tasks.obi.json > edited.json &&
>   mv edited.json tasks.obi.json
$ ob invoke tasks.obi.json tasks.list
using binding listTasks.api
[{"id":"t_1","title":"Fix the gate"}]
```

**Request bodies.** 0.1 mixed the body's fields with the other inputs. 0.2 puts
the body under `payload`.

```console
$ ob-0.1 operation exec interface.json createTask --input '{"title":"Water the beds"}'
{"id":"t_2","title":"Water the beds"}
```

The same call with 0.2:

```console
$ ob invoke tasks.obi.json createTask --input '{"payload":{"title":"Water the beds"}}'
using binding createTask.api
about to send POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
{"id":"t_3","title":"Water the beds"}
```

You can change your callers, or give the operation its old input back. For an
operation whose only input is a required JSON object body, make that object the
input schema and set the binding's `body` to `"*"`:

```console
$ jq '.operations.createTask.input |= .properties.payload |
>   .bindings["createTask.api"].data.input = {"body": "*"}' tasks.obi.json > edited.json &&
>   mv edited.json tasks.obi.json
$ ob validate tasks.obi.json --kinds
tasks.obi.json: conformant; 1 source and 4 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision ca72aff)
$ ob invoke tasks.obi.json createTask --input '{"title":"Oil the hinge"}'
using binding createTask.api
about to send POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
{"id":"t_4","title":"Oil the hinge"}
$ ob source pull tasks.obi.json --check
api   local.openapi-3.1.r4   read in full
  current     bindings/createTask.api
  current     bindings/getTask.api
  current     bindings/listTasks.api
  current     bindings/whoAmI.api
  current     schemas/Task
found nothing stale, unmatched or in conflict
hint: the check compared api's bindings with the source data the document holds; to compare a newer copy of the description, re-add it from its file with --dry-run:
    ob source add tasks.obi.json api --from '<file>' --replace --dry-run
```

Both edits survive a later pull.

## 6. Give 0.2 its own credentials

0.1 stored a credential for a URL and used it for every document that called
that URL. 0.2 stores one for a document and a source in it. Get the credential
from wherever you first got it, since `ob` shows stored values only masked.
Ask what the call needs:

```console
$ ob invoke tasks.obi.json whoAmI --no-input
using binding whoAmI.api
error: whoAmI.api needs more context for api: Supply the credentials of one security alternative for http://127.0.0.1:4010. (CONTEXT_REQUIRED)
  missing login for operation whoAmI: bearerAuth (no credential)
hint: ob invoke tasks.obi.json whoAmI --no-input --preflight prints what to supply; ob context set tasks.obi.json api - stores it
```

[Call an operation that needs
sign-in](getting-started.md#call-an-operation-that-needs-sign-in) shows how to
write the file. Storing it does not touch the credential 0.1 uses.

```console
$ ob context set tasks.obi.json api @context.json
stored context for tasks.obi.json api
$ rm context.json
$ ob invoke tasks.obi.json whoAmI
using binding whoAmI.api
{"name":"Sam"}
```

If you move or copy the document, store the credential again for the new path.
Replacing a changed description removes the stored credential, unless you add
`--keep-context` or say yes when `ob` asks at a terminal. Even then `ob` does not
keep a renewal token, or a credential that the new description would send in an
address or to another server. It says so.

## 7. Change your scripts

| 0.1 | 0.2 |
| --- | --- |
| `ob init` | Nothing to set up. In 0.2, `ob init x.json` starts a document and needs the file name. |
| `ob info` | `ob --version` |
| `ob create api.json -o x.json` | `ob init x.json`, then `ob source add x.json api --from api.json --pull` |
| `ob sync x.json` | Three commands. See [Replace `ob sync`](#replace-ob-sync). |
| `ob sync x.json -o y.json --pure` | Not needed. 0.2 adds no `x-ob` fields, except one that holds the prefix if you pull with `--prefix`. |
| `ob status x.json` | `ob source add x.json api --from api.json --replace --check` for a changed description, and `ob source pull x.json --check` for the document's entries |
| `ob conflicts x.json` | `ob source pull x.json --check` lists each entry that differs from the source |
| `ob operation exec x.json op` | `ob invoke x.json op` |
| `ob binding exec --input <json>` | No equivalent for a binding given as JSON. `ob invoke x.json op --binding <key>` calls through one binding of a document. |
| `ob operation list`, `ob source list` | `ob show x.json` |
| `ob operation add`, `rename` or `remove`, `ob source remove` | Edit the file, then `ob validate x.json` |
| `ob validate x.json --strict` | `ob validate x.json`, which has no `--strict` or `--skip-roles` |
| `ob compat target.json candidate.json` | `ob compat candidate.json target.json`. **The order is reversed.** |
| `ob merge target.json source.json` | The same command, but **it writes at once**. 0.1 asked about each change and, outside a terminal, wrote nothing without `--all` or `--yes`. Add `--dry-run` to look first. A new binding for an operation that you already have is refused until you name it with `--attach <binding>`, or leave it out with `--ours`. One that differs from yours under the same key needs `--theirs`, and `--attach` as well where its calls could go to another server or program. |
| `ob diff a.json b.json` | `git diff`, or `ob compat` for what matters to callers |
| `ob fetch <url>` | `ob get <url> x.json` |
| `ob context set <url> --bearer-token -` | `ob context set x.json api @context.json` |
| `ob context get <url>` | `ob context list x.json api` |
| A script or shell alias around `ob operation exec x.json op` | Use `ob invoke ./x.json op` or `ob ./x.json --exact op`. Use an absolute path if the working directory can change. See [Save the commands for another caller](getting-started.md#save-the-commands-for-another-caller). |
| `ob format` | `ob kind` |
| `-o file` on any command | `> file`, on commands that print their result. A command that changes a document does so in place. Give it `-` to keep the original, as in `ob fmt - < x.json > y.json`. |
| `-F yaml` | `-F json`, on commands that have a report |

A script that runs `ob compat` with the arguments in the 0.1 order gets no
error. It gets the answer to the opposite question.

### Replace `ob sync`

```sh
ob source add x.json api --from api.json --replace &&
  ob source pull x.json api --apply &&
  ob source pull x.json --check
```

Here `api` is the source's key. Use one that `ob show x.json` lists under
`Sources`. With any other key, these commands add a second source, leave the old
one as it was, and still exit 0.

Keep the `&&`. Without it, a script can exit 0 when `api.json` is missing.

1. The first command takes in the new description. If you have stored
   credentials, add `--keep-context`. If you first added the source with
   `--location`, give the same one again, or `ob` drops it with a warning.
   Adding `--pull` here does not replace the second command. It updates no
   existing operation and still exits 0.
2. The second adds new operations and updates existing ones, even where that can
   break a caller. Run it with `--dry-run` first to see the change.
3. The third names what is left for you to settle. It then exits 1, or 4 if
   `ob` could not judge an entry. Stop there and have someone look.

What to do with an entry that is left:

- **An output change that breaks callers.** Accept it with `ob source pull x.json
  api --apply=schemas/Task`, using the entry's own name.
- **An operation it cannot find.** Calls to it are refused. First check whether
  the API moved or renamed it. Without an unchanged `operationId`, a move looks
  like one removal and one addition. If it moved, change the path in that
  binding's `data`, and delete the second copy of the operation and its binding
  that `--apply` added. Only if it is really gone, run `ob source pull x.json api
  --prune`.

Then run the third command again.

Read the output even when the exit status is 0. If you wrote an operation by
hand and the API offers one with the same name and other schemas, `ob` prints a
conflict and leaves the API's version out, but does not exit 1 for it.

### Check exit statuses

0.1 used 1 for most failures and 2 for some mistakes in a command. In 0.2:

| Status | Meaning |
| --- | --- |
| 1 | A definite no, or a call that failed |
| 2 | A mistake in the command, a file it cannot read, or a service it could not reach, so no call was sent |
| 3 | A refusal |
| 4 | No verdict |

A script that tries again when a service is down has to look for 2, where 0.1
gave 1. `ob help exit-codes` has the details.

## Go back to 0.1

Nothing needs undoing in your 0.1 project. Check it against the record from
step 2, then use it.

```console
$ shasum -a 256 -c before.sha256
interface.json: OK
.openbindings/config.json: OK
$ ob-0.1 status interface.json
Tasks 1.0.0  (openbindings 0.1.0)

Sources (1)
  tasksOpenapi      openapi@3.1     tasks.openapi.json      in sync (synced just now, ob 0.1.0)

Operations (4)  — 4 managed

Bindings (4)  — 4 managed

All sources in sync.
```

A call works as before:

```console
$ ob-0.1 operation exec interface.json getTask --input '{"id":"t_1"}'
{"id":"t_1","title":"Fix the gate"}
```

If you want to remove the practice credential, do it while `ob` still runs
0.2. Check with `ob --version` and return to the folder with the
`tasks.obi.json` you made in step 4. Use the same account, `OB_PROFILE` and
`OB_CONFIG_DIR` settings as in step 6. Leave any setting you did not use
unset.

Preview what would be removed. This leaves the stored context in place.

```console
$ ob context remove tasks.obi.json api --dry-run
context profile default
would remove the context stored for tasks.obi.json api, including any operation choices and renewal tokens
```

If the preview identifies the right document and source, remove their
stored context from this profile. This does not revoke credentials at the
service.

```console
$ ob context remove tasks.obi.json api
removed the context stored for tasks.obi.json api
```

If the context is already absent, there is nothing to remove. If removal
fails, keep the 0.2 program and configuration folder so you can try again.
Leave shared and default configuration folders in place.

To make plain `ob` mean 0.1 again, open a new terminal, or remove the `export
PATH` line for 0.2 if you added one to your shell's startup file. If you
replaced the old program, copy the saved one back over it.

Two limits on going back:

- Nothing turns a 0.2 document into a 0.1 one. Keep `interface.json` until you
  are sure you no longer need it, and repeat by hand any change you made only
  in the 0.2 document.
- 0.1 damages 0.2 documents. Once plain `ob` means 0.1 again, [keep it away from
  them](#2-install-02-and-keep-its-files-apart).
