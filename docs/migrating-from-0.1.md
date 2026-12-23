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
| AsyncAPI, gRPC, Connect, GraphQL, MCP, Workers RPC, usage or operation graph sources | Cannot be called. No built-in support. |
| `ob serve`, `ob mcp`, `ob codegen`, `ob conform`, `ob demo` | No such command. |
| Delegates in `.openbindings/config.json`, `exec:` ones included | Not read. 0.2 has a different kind of delegate, described in `ob help delegation`. |
| Headers, cookies, environment values or metadata stored with `ob context set` | No equivalent for arbitrary ones. 0.2 stores what the source's kind asks for, such as credentials and a server choice. |
| Interface documents written as YAML | Interface documents must be JSON. API descriptions can still be YAML. |

If a row you depend on has no equivalent, stay on 0.1 for that work. The two
versions can run side by side.

## What 0.1 left on your machine

| What | Where | What 0.2 does with it |
| --- | --- | --- |
| Interface documents | Wherever you saved them, with `"openbindings": "0.1.0"` inside | Refuses them (exit 3) and does not change them. `ob show <file> -F json` prints one as it is. |
| Project settings | `.openbindings/` in a project folder | Ignores them. |
| Your settings and contexts | `openbindings` in your configuration folder: `~/Library/Application Support` on macOS, `$XDG_CONFIG_HOME` or `~/.config` on Linux, `%AppData%` on Windows | Ignores them. 0.2 uses a separate folder named `ob`, in `$XDG_CONFIG_HOME` or `~/.config` on macOS and Linux and in `%APPDATA%` on Windows. |
| Tokens, API keys and passwords | Your system's credential store, under the service name `openbindings` | Never looks there. 0.2 makes its own entries, under other names. |

## 1. Keep the 0.1 program

Both programs are called `ob`. Before you install anything, save a copy of the
old one under another name, in a folder on your `PATH`. This example uses
`~/bin`.

```sh
mkdir -p ~/bin
cp "$(command -v ob)" ~/bin/ob-0.1
export PATH="$HOME/bin:$PATH"
```

ob 0.1 has no version command. The help page tells them apart. This line is
only in 0.1:

```console
$ ob-0.1 --help | grep codegen
  codegen     Generate a typed client from an OpenBindings interface
```

If you no longer have the 0.1 program, the [v0.1.0
release](https://github.com/openbindings/ob/releases/tag/v0.1.0) still has it.
[`legacy-checksums.txt`](../legacy-checksums.txt) lists the SHA-256 of each
archive.

## 2. Build 0.2 and keep its files apart

Follow [Install](getting-started.md#install) to build 0.2 and put it on your
`PATH`. Then give 0.2 a folder of its own while you try it.

```sh
export OB_CONFIG_DIR="$HOME/ob-0.2-trial"
```

```console
$ ob --version
ob 0.2.0-alpha.1 (OpenBindings 0.2.0, revision 7f9d9b6)
```

The rest of this page uses the practice service from [Getting
started](getting-started.md#from-an-openapi-description-to-a-call), so you can
try every step before touching your own project. With `tasks.openapi.json` in
an empty folder and the service running, these commands make a 0.1 project:

```sh
ob-0.1 init
ob-0.1 create tasks.openapi.json -o interface.json
```

For your own project, skip those two and put your file's name in place of
`interface.json`.

```console
$ ob-0.1 operation list interface.json
Operations (4)

  createTask  managed  1 binding(s)
  getTask  managed  1 binding(s)
  listTasks  managed  1 binding(s)
  whoAmI  managed  1 binding(s)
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
hint: ob help documents says which versions this ob reads
$ echo $?
3
```

Changing the version number by hand does not help. The fields inside differ
too.

## 4. Make a new document

Start from the API description, not from the 0.1 document. Use a new file name.

```console
$ ob init tasks.obi.json --name Tasks
wrote tasks.obi.json
$ ob source add tasks.obi.json api --from tasks.openapi.json
added source api (local.openapi-3.1.r3, 3 KB)
hint: ob source pull tasks.obi.json api pulls in what it offers
$ ob source pull tasks.obi.json api
api   local.openapi-3.1.r3   read in full
  added       operations/listTasks, bindings/listTasks.api
  added       operations/createTask, bindings/createTask.api
  added       operations/getTask, bindings/getTask.api
  added       operations/whoAmI, bindings/whoAmI.api
  added       schemas/Task
1 new binding of source api needs context according to preflight. Supply it with ob context set tasks.obi.json api -
added 4 operations, 1 schema and 4 bindings
$ ob validate tasks.obi.json --kinds
tasks.obi.json: conformant; 1 source and 4 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision 7f9d9b6)
```

If the description has been lost and the 0.1 document embeds it, it is under
`content` in that document's `sources`. Otherwise `location` says where 0.1
read it from.

Anything you wrote by hand in the 0.1 document has to be carried over by hand,
in your editor. That includes your own operations, changed schemas,
descriptions and transforms. The specification's [migration
page](https://github.com/openbindings/spec/blob/7f9d9b6980325d4ad90e7696ff857af7a2d15cf2/MIGRATING-0.1-TO-0.2.md#from-01)
maps each 0.1 field to its 0.2 form.

## 5. Compare the operations

```console
$ ob show tasks.obi.json
Tasks, declares OpenBindings 0.2.0

Operations
  listTasks    realized through listTasks.api
  createTask   realized through createTask.api
  getTask      realized through getTask.api
  whoAmI       realized through whoAmI.api

Sources
  api   local.openapi-3.1.r3   4 bindings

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
$ ob invoke tasks.obi.json createTask --input '{"payload":{"title":"Water the beds"}}'
using binding createTask.api
sending POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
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
tasks.obi.json: conformant; 1 source and 4 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision 7f9d9b6)
$ ob invoke tasks.obi.json createTask --input '{"title":"Oil the hinge"}'
using binding createTask.api
sending POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
{"id":"t_4","title":"Oil the hinge"}
$ ob source pull tasks.obi.json --check
api   local.openapi-3.1.r3   read in full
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
`--keep-context`.

## 7. Change your scripts

| 0.1 | 0.2 |
| --- | --- |
| `ob create api.json -o x.json` | `ob init x.json`, then `ob source add x.json api --from api.json --pull` |
| `ob sync x.json` | `ob source add x.json api --from api.json --replace --pull` |
| `ob sync x.json -o y.json --pure` | Not needed. 0.2 adds no `x-ob` fields. |
| `ob status x.json` | `ob source add x.json api --from api.json --replace --check` for a changed description, and `ob source pull x.json --check` for the document's entries |
| `ob operation exec x.json op` | `ob invoke x.json op` |
| `ob operation list`, `ob source list` | `ob show x.json` |
| `ob operation add`, `rename` or `remove`, `ob source remove` | Edit the file, then `ob validate x.json` |
| `ob validate x.json --strict` | `ob validate x.json`, which has no `--strict` or `--skip-roles` |
| `ob compat target.json candidate.json` | `ob compat candidate.json target.json`. **The order is reversed.** |
| `ob merge target.json source.json` | `ob merge target.json source.json`, with different options |
| `ob diff a.json b.json` | `git diff`, or `ob compat` for what matters to callers |
| `ob fetch <url>` | `ob show <url> -F json > x.json` |
| `ob context set <url> --bearer-token -` | `ob context set x.json api @context.json` |
| `ob context get <url>` | `ob context list x.json api` |
| `ob format` | `ob kind` |
| `-o file` on any command | `> file` |
| `-F yaml` | `-F json`, on commands that have a report |

Check exit statuses too. 0.1 used 1 for most failures and 2
for some mistakes in a command. In 0.2, 1 is
a definite no or a failed call, 2 is a mistake in the command or a file it
cannot read, 3 is a refusal and 4 is no verdict. `ob help exit-codes` has the
details.

A script that runs `ob compat` with the arguments in the 0.1 order gets no
error. It gets the answer to the opposite question.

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
$ ob-0.1 operation exec interface.json getTask --input '{"id":"t_1"}'
{"id":"t_1","title":"Fix the gate"}
```

To make plain `ob` mean 0.1 again, open a new terminal, or remove the `export
PATH` line for 0.2 if you added one to your shell's startup file. If you
replaced the old program, copy the saved one back over it.

To remove what 0.2 stored, first remove each credential, then delete the
folder:

```console
$ ob context remove tasks.obi.json api
removed the context stored for tasks.obi.json api
$ rm -r "$OB_CONFIG_DIR"
```

If you ran 0.2 without `OB_CONFIG_DIR`, use the same `ob context remove`
commands, then delete the `ob` folder named under [What 0.1 left on your
machine](#what-01-left-on-your-machine). The `openbindings` folder beside it
belongs to 0.1. Leave it.

Two limits on going back:

- Nothing turns a 0.2 document into a 0.1 one. Keep `interface.json` until you
  are sure you no longer need it, and repeat by hand any change you made only
  in the 0.2 document.
- Do not run 0.1 commands that write on a 0.2 document. 0.1 does not always
  refuse one. For example, `ob-0.1 merge` can rewrite it in a mixture of both
  formats.
