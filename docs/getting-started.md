# Getting started with ob

This page installs `ob`, writes a first document, then turns an OpenAPI
description into a document you can call. At the end the API has its own
commands, such as `ob tasks list-tasks`. It takes one terminal for `ob`, one
for a small practice service, and no account or real credential.

Coming from ob 0.1? Read [Moving from ob 0.1 to 0.2](migrating-from-0.1.md)
first. The two versions share a program name and use different commands.

## Install

ob 0.2 is not released, so there is no package or download for it yet.
Homebrew and the GitHub release page give you 0.1.0, which does not have the
commands on this page. Build it from source instead. The practice
service also needs Python 3.9 or later.

### From source

You need Git and [Rust installed through
rustup](https://www.rust-lang.org/tools/install). The checkout pins the Rust
version, and rustup fetches that version on the first build. The first build
also downloads the dependencies. A bare Linux system needs a C compiler as
well, such as the one in the `build-essential` package on Debian and Ubuntu.

```sh
git clone https://github.com/openbindings/ob.git
cd ob
cargo build --locked --release
```

The build ends with a line like ``Finished `release` profile [optimized]``.
Expect it to take several minutes. Then, in the same folder:

```sh
export PATH="$PWD/target/release:$PATH"
export EXAMPLES="$PWD/docs/examples"
```

Windows does not replace a program while it runs. If a later build or copy ends
with `Access is denied`, end each `ob` that is still running, for example a call
that waits in another window, and try again. Task Manager lists them as `ob.exe`.

### From a folder with a built ob

Skip this if you built `ob` yourself. Reviewers of the draft can have a folder
with a program for a Mac with an Apple processor. Make the checks that its
`INSTALL.md` describes, then put its path in the first line:

```sh
cd /path/to/release-candidate
mkdir -p "$HOME/ob-0.2"
tar -xzf cli/aarch64-apple-darwin/ob-*.tar.gz -C "$HOME/ob-0.2" --strip-components 1
export PATH="$HOME/ob-0.2:$PATH"
export EXAMPLES="$PWD/examples/cli"
```

### Make a practice folder

`EXAMPLES` names the folder with the practice files. `OB_CONFIG_DIR` keeps
anything `ob` stores inside the practice folder, away from your own settings.
Use the same terminal for the walkthrough. These examples use the default
profile. Leave `OB_PROFILE` unset in this terminal. To do the walkthrough again,
delete the `ob-practice` folder first.

```sh
mkdir -p "$HOME/ob-practice"
cp "$EXAMPLES/tasks.openapi.json" "$EXAMPLES/tasks_service.py" "$HOME/ob-practice/"
cd "$HOME/ob-practice"
export OB_CONFIG_DIR="$PWD/config"
```

The `export` lines last until you close this terminal. These commands are for
a macOS or Linux shell. Check that you are running 0.2:

```console
$ ob --version
ob 0.2.0-alpha.1 (OpenBindings 0.2.0, revision ca72aff)
$ ob kind
KIND                       SUPPORTS               PROVIDER
local.openapi-3.2.r5       check, pull, invoke    built in (preview)
local.openapi-3.1.r4       check, pull, invoke    built in (preview)
local.openapi-3.0.r4       check, pull, invoke    built in (preview)
local.openapi-2.0.r4       check, pull, invoke    built in (preview)
local.usage-7.7.r2         check, invoke          built in (preview)
local.mcp.r1               check, pull, invoke    built in (preview)
local.operation-graph.r1   invoke                 built in (preview)
local.json-literal.r1      check, invoke          built in (preview)
local.jsonata.r2           check, invoke          built in (preview)
```

If `ob --version` says `unknown flag`, your shell found ob 0.1. Go back to the
checkout first, or to the folder with the built `ob`, and run the block with
`export PATH` again. Then return to `ob-practice`. `ob kind` lists the kinds of
source this build can read and call. The first four are for HTTP APIs described
with OpenAPI or Swagger, which this page uses. The fifth is for [command-line
programs](command-line-programs.md), and the sixth for MCP servers. The seventh
makes one operation out of [several others](operation-graphs.md), and the last
answers with a fixed value. All are previews whose names and behavior can
change.

## Write a first document

An OpenBindings interface document, or OBI, is a JSON file that names what a
piece of software can do. `ob init` starts one.

```console
$ ob init notes.obi.json --name Notes
wrote notes.obi.json
$ cat notes.obi.json
{
  "openbindings": "0.2.0",
  "name": "Notes",
  "operations": {}
}
```

No command of `ob` writes an operation of your own. You edit the file. Open
`notes.obi.json` in your editor and change the `operations` line to:

```json
  "operations": { "addNote": {} }
```

Then check the file and look at the operation.

```console
$ ob validate notes.obi.json
notes.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)
$ ob show notes.obi.json addNote
addNote

Aliases           none
Tags              none
Input schema      none
Output schema     none
Examples          none
Bindings          none
Dependencies      none
```

"Conformant" means the document follows the OpenBindings rules. This one
cannot be called yet, because it says nothing about how to reach `addNote`.
`ob help obi` explains each part of a document and shows the smallest example
of each.

## From an OpenAPI description to a call

In a second terminal, go to the `ob-practice` folder and start the practice
service. It listens only on your own machine.

```sh
python3 tasks_service.py
```

Wait for this line before you go on:

```text
Task service on http://127.0.0.1:4010. Press Ctrl+C to stop.
```

If it says that the port is in use, leave the other program running. Change
`4010` in `tasks.openapi.json` to another number, such as `4011`, and start the
service again. Use your number wherever this page shows 4010.

Back in the first terminal, start a document and add the service's
description to it.

```console
$ ob init tasks.obi.json --name Tasks
wrote tasks.obi.json
$ ob source add tasks.obi.json api --from tasks.openapi.json
added source api (local.openapi-3.1.r4, 4 KB)
hint: ob source pull tasks.obi.json api pulls in what it offers
```

`api` is a name you choose for the source. `ob` copied the description into
the document and picked the kind that matches its OpenAPI version. Now pull in
the operations it offers.

```console
$ ob source pull tasks.obi.json api
api   local.openapi-3.1.r4   read in full
  added       operations/listTasks, bindings/listTasks.api
  added       operations/createTask, bindings/createTask.api
  added       operations/getTask, bindings/getTask.api
  added       operations/whoAmI, bindings/whoAmI.api
  added       schemas/Task
1 new binding of source api needs context according to preflight: whoAmI.api. Supply it with ob context set tasks.obi.json api -
added 4 operations, 1 schema and 4 bindings
```

Only `whoAmI` needs a login, which comes
[below](#call-an-operation-that-needs-sign-in). With `--pull`, `ob source add`
does both steps in one.

The report names everything it added. A binding connects an operation to the
part of a source that carries it out, here one HTTP request. An item it left
out would be listed as omitted, with the reason. Check the result, and see it as
a whole:

```console
$ ob validate tasks.obi.json --kinds
tasks.obi.json: conformant; 1 source and 4 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision ca72aff)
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

Now call it.

```console
$ ob invoke tasks.obi.json listTasks
using binding listTasks.api
[{"id":"t_1","title":"Fix the gate"}]
$ ob invoke tasks.obi.json getTask --input '{"id":"t_1"}'
using binding getTask.api
{"id":"t_1","title":"Fix the gate"}
```

The result goes to standard output. The `using binding` line goes to standard
error, so a pipe or a redirect receives the result alone.

### Send a request body

`ob show` tells you what an operation takes.

```console
$ ob show tasks.obi.json createTask
createTask
  Add a task

Aliases           none
Tags              none
Input schema      {
                    "type": "object",
                    "properties": {
                      "payload": {
                        "type": "object",
                        "properties": { "title": { "type": "string" } },
                        "required": ["title"]
                      }
                    },
                    "required": ["payload"],
                    "additionalProperties": false
                  }
Output schema     {"$ref":"#/schemas/Task"}
Examples          none
Bindings          createTask.api   api   local.openapi-3.1.r4
Dependencies      none
```

A pull puts the request body under one input member named `payload`.

```console
$ ob invoke tasks.obi.json createTask --input '{"payload":{"title":"Water the beds"}}'
using binding createTask.api
about to send POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
{"id":"t_2","title":"Water the beds"}
```

Without `payload`, the call is refused and not sent.

```console
$ ob invoke tasks.obi.json createTask --input '{"title":"Water the beds"}'
using binding createTask.api
warning: binding createTask.api does not use the input member "title"
error: createTask.api refused the call: body-required-absent: The request body is required, and the request gives none (OA31-055). Correct the invocation input at "/payload". (ERR_REFUSED)
  refusal class: cannotBeSent
  the call was not sent
hint: correct /payload in the call input supplied with --input
$ echo $?
3
```

### Check values

`ob invoke` does not check your input or the service's answer against the
document's schemas. `ob validate` does. Put a request in a file and run the
three steps together, so that a failed check stops the sequence.

```console
$ echo '{"payload":{"title":"Oil the hinge"}}' > request.json
$ ob validate tasks.obi.json --operation createTask --input @request.json &&
>   ob invoke tasks.obi.json createTask --input @request.json > response.json &&
>   ob validate tasks.obi.json --operation createTask --output @response.json
createTask
  input 1    satisfies
using binding createTask.api
about to send POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
createTask
  output 1   satisfies
$ cat response.json
{"id":"t_3","title":"Oil the hinge"}
```

The input check also finds a misspelled member where the schema allows no others,
as here beside `payload` but not inside it. A call does not refuse one. It ignores
each outer member that its binding does not use, and a warning names them, as for
`title` above. A binding may leave out a member on purpose.
`ob validate tasks.obi.json --kinds` shows an author which declared members a
binding does not use.

A failed output check cannot undo the request that was already sent. Without
the input check, a bad value goes to the service, and the service has to refuse
it:

```console
$ ob invoke tasks.obi.json createTask --input '{"payload":{}}'
using binding createTask.api
about to send POST to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
error: POST /tasks: http://127.0.0.1:4010 answered with status 400, so the call did not succeed; the call may have taken effect (OA31-117). The service's response content may explain the status (openbindings.openapi.status)
  content: {"error": "send a JSON object with a title"}
```

### Call an operation that needs sign-in

`whoAmI` needs a bearer token. `--preflight` asks what a call needs without
making the call.

```console
$ ob invoke tasks.obi.json whoAmI --preflight --no-input
{"binding":"whoAmI.api","source":"api","challenge":{"message":"Supply the credentials of one security alternative for http://127.0.0.1:4010.","schema":{"title":"bearerAuth","type":"object","properties":{"security":{"type":"array","uniqueItems":true,"minItems":1,"maxItems":1,"items":{"enum":["bearerAuth"]}},"credentials":{"type":"object","properties":{"http://127.0.0.1:4010":{"type":"object","properties":{"bearerAuth":{"type":"string","writeOnly":true,"description":"A bearer token, sent in the Authorization header."}},"required":["bearerAuth"]}},"required":["http://127.0.0.1:4010"]}},"required":["security","credentials"]}}}
error: whoAmI.api needs more context for api: Supply the credentials of one security alternative for http://127.0.0.1:4010. (CONTEXT_REQUIRED)
  missing login for operation whoAmI: bearerAuth (no credential)
hint: supply it with ob context set tasks.obi.json api - (an object the schema above describes), or for one call with --context @FILE
```

The JSON names the service, `http://127.0.0.1:4010`, and the credential,
`bearerAuth`. Put the answer in a file named `context.json`. Use the address that
the message above names. The practice service accepts the made-up token
`example-token`.

```json
{
  "security": ["bearerAuth"],
  "credentials": {
    "http://127.0.0.1:4010": { "bearerAuth": "example-token" }
  }
}
```

Store it for this document and source, delete the file, then call.

```console
$ ob context set tasks.obi.json api @context.json
stored context for tasks.obi.json api
$ rm context.json
$ ob invoke tasks.obi.json whoAmI
using binding whoAmI.api
{"name":"Sam"}
$ ob context list
DOCUMENT         SOURCE   STALE   MEMBERS
tasks.obi.json   api      no      credentials (http://127.0.0.1:4010 (bearerAuth)), security ["bearerAuth"]
```

The list shows the name of the credential and never the token. Because
`OB_CONFIG_DIR` is set, `ob` stores context in plain files under `config`.
Programs running as you can read those files and select any of your profiles.
Without `OB_CONFIG_DIR`, `ob` uses your system's credential store where
available, and on Windows a file that Windows encrypts for your account.
Remove the local record when you are done. Keep the same `OB_PROFILE` and
`OB_CONFIG_DIR` settings for the listing and the removal.

```console
$ ob context remove tasks.obi.json api
removed the context stored for tasks.obi.json api
```

### When the description changes

The document holds its own copy of the description. A changed file has no
effect until you add it again. To see this, open `tasks.openapi.json` and add
the following directly after the line `"/tasks/{id}": {`:

```json
      "delete": {
        "operationId": "deleteTask",
        "summary": "Delete a task",
        "parameters": [
          { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
        ],
        "responses": { "204": { "description": "Deleted" } }
      },
```

First see whether the copy differs, then replace it and pull.

```console
$ ob source add tasks.obi.json api --from tasks.openapi.json --replace --check
would replace source api (local.openapi-3.1.r4, 4 KB)
$ ob source add tasks.obi.json api --from tasks.openapi.json --replace
replaced source api (local.openapi-3.1.r4, 4 KB)
hint: ob source pull tasks.obi.json api pulls in what it offers
$ ob source pull tasks.obi.json api
api   local.openapi-3.1.r4   read in full
  current     bindings/createTask.api
  current     bindings/getTask.api
  current     bindings/listTasks.api
  current     bindings/whoAmI.api
  current     schemas/Task
  added       operations/deleteTask, bindings/deleteTask.api
added 1 operation and 1 binding
```

The practice service already has this operation, so you can call it. It returns
no content.

```console
$ ob invoke tasks.obi.json deleteTask --input '{"id":"t_3"}'
using binding deleteTask.api
about to send DELETE to http://127.0.0.1:4010, the description's server. No context is stored or given for source api in this document.
$ ob invoke tasks.obi.json listTasks
using binding listTasks.api
[{"id":"t_1","title":"Fix the gate"},{"id":"t_2","title":"Water the beds"}]
```

`ob source add --replace --check` exits 1 when the source would change and 0
when it would not. A pull adds new entries. It does not update or delete
existing ones unless you pass `--apply` or `--prune`, and it exits 0 either way.
If a path in the description moved, its operation cannot be called until the
binding has the new path. `--apply` changes it if the operation kept its
`operationId`. Otherwise, change it yourself in the binding's `data`. `ob source
pull tasks.obi.json --check` exits 1 while an existing entry no longer matches,
and 0 if there are only new operations. `ob help pulling-sources` describes the
rest. Replacing a changed source also removes its stored credentials in the
selected profile, and `ob` says so. Add `--keep-context` to keep those that the
new description uses as before. Other profiles can still have stale records for
this source.

## Give a document its own commands

### Use the file as a command

With a document's file as its first word, `ob` has a command for each operation.
Nothing is saved for it:

```console
$ ob tasks.obi.json
The interface in tasks.obi.json, which calls itself "Tasks"

Usage: ob [ob's options] tasks.obi.json [--exact] <command> [options]

Commands:
  create-task   Add a task
  delete-task   Delete a task
  get-task      Show one task
  list-tasks    List every task
  who-am-i      Show who is signed in

Before the command:
  --exact   Take the name only as an operation's exact key or alias. Use it in
            scripts: a changed interface may give a spelled name to another
            operation.

ob's options go first, and 'ob invoke --help' describes them:
  --binding, --context, --yes, --no-input, --format, --frames, --preflight, --timeout

Run 'ob tasks.obi.json <command> --help' for the options of a command.
$ ob tasks.obi.json list-tasks
using binding listTasks.api
[{"id":"t_1","title":"Fix the gate"},{"id":"t_2","title":"Water the beds"}]
```

This is the call `ob invoke tasks.obi.json listTasks`. A first word with a dot or
a slash is a file, and one that begins with `https://` or `http://` is an address.
`ob help commands` has the other rules.

### Give it a shortcut

A shortcut is a word of your own for a file or an address. It works from any
folder:

```console
$ ob shortcut add tasks tasks.obi.json
added shortcut tasks for /home/sam/ob-practice/tasks.obi.json: Tasks, 5 operations
$ ob tasks list-tasks
using binding listTasks.api
[{"id":"t_1","title":"Fix the gate"},{"id":"t_2","title":"Water the beds"}]
$ ob list
In this folder
  FILE             TITLE   OPERATIONS
  notes.obi.json   Notes   1
  tasks.obi.json   Tasks   5

From anywhere
  SHORTCUT   TITLE   OPERATIONS   FILE
  tasks      Tasks   5            /home/sam/ob-practice/tasks.obi.json
```

`ob` saves the word and the full path, and nothing of the document. So an edit of
the file counts at the next call. `ob list` shows what you can use from here: the
interfaces in this folder, and every shortcut. TITLE is the name that the document
gives itself. To use an interface, type its file or its shortcut.

The word also works in the other commands, if no file in the folder has that name:

```console
$ ob validate tasks
/home/sam/ob-practice/tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)
```

The `--name Tasks` option on `ob init` gave the document its title.
`ob shortcut add` gave this computer a way to find the file.

### Save the commands for another caller

Use a fresh output filename. The shell replaces an existing file when you
use `>`. These commands assume the practice folder has no file called `tasks`.

```console
$ ob describe tasks > saved-commands.obi.json
$ ob invoke saved-commands.obi.json listTasks
using binding ob /home/sam/ob-practice/tasks.obi.json listTasks
[{"id":"t_1","title":"Fix the gate"},{"id":"t_2","title":"Water the beds"}]
```

The saved commands contain the absolute path to the file. Check that path
before sharing the document. The caller needs access to the same location
and an `ob` on its PATH. Moving the shortcut changes what `ob tasks` means
here. The saved command still reads the original location, including later
edits, and fails if the file is missing.

If a later version of `ob` adds a command named `tasks`, the ambiguous call
stops. Try `ob ./tasks.obi.json list-tasks`, then add a free word with
`ob shortcut add chores ./tasks.obi.json`. Check `ob chores list-tasks`
before removing the old shortcut. Keep the same file location so its
context remains available.

To finish the example, remove the shortcut. The saved commands still work.

```console
$ ob shortcut remove tasks
removed shortcut tasks; /home/sam/ob-practice/tasks.obi.json and what is stored for it stay as they are
$ ob invoke saved-commands.obi.json listTasks
using binding ob /home/sam/ob-practice/tasks.obi.json listTasks
[{"id":"t_1","title":"Fix the gate"},{"id":"t_2","title":"Water the beds"}]
```

Continue with [your own description](#use-your-own-description) or
[clean up](#clean-up).

## Use your own description

The same steps work with an OpenAPI 3.0, 3.1 or 3.2 or Swagger 2.0 file, in
JSON or YAML, or with the URL of one. Replace `tasks.openapi.json` after
`--from`. Three things to know:

- `ob` does not sign in to read a description. Download one that needs a login
  first. For supported multi-file OpenAPI 3 descriptions, use a local file with
  `--location` and supply each referenced file with `--resource`. Other layouts
  need a reviewed bundle. See `ob help adding-sources`.
- A description whose server address is relative, such as `/v1`, does not say
  which host to call. Add `--location` with the URL where the description is
  published. For a URL, `ob` uses the final location after redirects by default.
  Review the servers before calling. Embedding a description or moving servers
  into a bundle can change where a call goes and whether it needs a base URL
  in context. Use `--dry-run` to preview an import. To keep the reviewed bytes,
  use a local file and supply its intended `--location`.
- `ob invoke` on your own service makes real requests. `--preflight` shows
  what a call needs without making it.

## Clean up

The Guide on the OpenBindings website goes on with this folder and this service.
Keep both if you want to read on there. Otherwise, stop the service with Ctrl+C,
close the terminal and delete the `ob-practice` folder. Your own `ob` settings
were not touched.

## Where to look next

- `ob <command> --help` has the full page for each command, with examples.
- `ob help exit-codes` lists the exit statuses for scripts.
- `ob help openapi` covers credentials, server choice and request bodies.
- [Calling a command-line program with ob](command-line-programs.md) shows how to
  write a document for a program on your computer.
