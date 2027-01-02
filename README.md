<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="icon-dark.svg">
    <img alt="" src="icon.svg" width="80" height="80">
  </picture>
</p>

# OpenBindings CLI (`ob`)

Turn a service description into commands you can inspect and run. With
[`ob`](docs/getting-started.md), you can pull operations from a source, save
them in an OpenBindings interface document (OBI), check the document and
call an operation by name.

To try ob 0.2 without
contacting a service, [build the binary](#build-and-try-it) and
[import the Tasks example](#explore-a-source-with-pull). The result is a
local file you can open in an editor or [use as a command](#use-a-document-as-a-command).

## Build and try it

[Getting started](docs/getting-started.md) goes from a clean checkout to a
first document and a call to a practice API. [Moving from ob 0.1 to
0.2](docs/migrating-from-0.1.md) covers what 0.2 does with 0.1 files, how to
keep both programs, and how to go back.

In short, with Git and [Rust installed through
rustup](https://www.rust-lang.org/tools/install):

```sh
git clone https://github.com/openbindings/ob.git
cd ob
cargo build --locked --release
./target/release/ob --help
```

`rust-toolchain.toml` pins the toolchain. The SDK and the OpenAPI client, whose native companion is the built-in transport, are dependencies at pinned Git revisions. ob builds on Linux, macOS and Windows, and its tests run on all three. Some of them are about what only Unix has, such as modes and signals, and run on Linux and macOS only.

## Explore a source with pull

An OBI can be temporary. To explore a local OpenAPI description, start with
a fresh file and inspect what the kind offers. From the checkout, with the
practice API's description:

```sh
./target/release/ob init preview.obi.json
./target/release/ob source add preview.obi.json api --from docs/examples/tasks.openapi.json
./target/release/ob source pull preview.obi.json api -F json
./target/release/ob source pull preview.obi.json api --check -F json
```

Look for `listTasks` and `createTask` in the resulting file. The first pull
adds callable bindings to the preview. Read its report
for skipped items and for details that the preview cannot hold. The
check compares the result with the stored description without editing
the file. Keep the preview or discard it after inspection.

With built-in OpenAPI 3.x support, look under each source's
`supplementaryNotices` for `openbindings.openapi.receiver-inventory`.
Its `details` list webhook and callback declarations and their methods,
even when the parent operation has no projected binding. A partial
inventory lists unresolved sites in `deferred`. A missing notice leaves
discovery unknown, including when the extra detail would exceed the
available space. Delegated notices stay in the provider's `report`.

An API can also describe requests the provider sends. Importing that API
as a client does not declare those callbacks or webhooks as dependencies
of the client. Pull coverage alone cannot establish which receivers the
provider needs.

### Describe the service that sends callbacks

Suppose the order service may send updates to an address in the order.
When this file describes the order service itself, preview both the ordinary
pull and the dependencies of that service.

```sh
ob source pull orders.obi.json api --describe-service --dry-run -F json
```

Review `serviceCallbacks`, the proposed patch and the original source.
Each preview row links to a use through `site`. In this exact source snapshot
count object members from zero in source order, including extensions. Pick
`pathMember` in `paths`, find `parentMethod`, then pick `callbackMember`
in that operation’s `callbacks`. Follow references at each step. In the
resolved Callback Object read the key at `expressionMember` locally, then
check `receiverMethod`. The report omits the expression itself because it
may contain a private URL. Resource numbers follow admission order. Preview
again after reordering or editing the document.

Each direct callback use with a known contract adds a receiver operation
and a named dependency. A shared definition may appear under several
parents or target expressions. The preview keeps their uses separate.
The same key prefix applies to the parent and the pair. A callback sent
by the receiver belongs to a different service.

Omit `--dry-run` to apply the previewed kind of edit. To pick just one
callback, also pass `--callback-use` with that row's `selection`. The
ordinary parent pull still applies. Preview again if the file or proposed
parent edit has changed. A selection identifies an offer for this edit.
It grants no permission to send anything.

The host uses the supplied OpenAPI source and complete destination for
this edit. A delegated puller's ordinary additions cannot add dependencies.
An occupied name leaves the proposed pair unwritten. Inspect unresolved
mappings and any `unverifiedDependencies`. Earlier entries remain even if
the callback moved or disappeared. Compare them with the service's actual
uses before keeping, editing or removing them. No receiver is registered.

## Use a document as a command

With a file as its first word, `ob` has a command for each operation. Nothing
is installed or registered. With the preview from above:

```sh
./target/release/ob preview.obi.json                       # lists the commands
./target/release/ob preview.obi.json create-task --help    # its options, without a call
```

[Getting started](docs/getting-started.md) puts `ob` on your `PATH`, starts the
service behind this description and calls it. The commands below use its
`tasks.obi.json`.

A word with a dot or a slash is a file, so a file never hides a command. An
address works too, such as `ob https://api.example.com list-tasks`: `ob` reads the
document there each time and keeps no copy. From an address it starts no program and
calls nothing on this computer or in a private network, except the host and port that
served it. `ob get` saves a file, which has no such limit. `ob help commands` and
`ob help programs` have the rules.

A shortcut is a word of your own for a file or an address, and works from any
folder:

```sh
ob shortcut add tasks ./tasks.obi.json
ob tasks list-tasks                                   # the same call as with the file
ob list                                               # the interfaces here, and your shortcuts
```

The word also works wherever a command reads an interface, as in `ob validate
tasks`, if no file here has that name. `ob` saves the word and the full path, and
nothing of the document. A shortcut never hides a command of `ob`.

Two shortcuts can name the same file. For example, if `document` and `doc`
both name that file, an operation keyed `format` with alias `fmt` is available
as `ob document format`, `ob document fmt`, `ob doc format` and `ob doc fmt`.
Changing `doc` leaves `document` alone. Use `--exact` to name the operation
by its key. This still follows the current shortcut and binding selection.

## Save commands for a program

With the shortcut above, choose a new output file and run these commands
from the same folder.

```sh
ob describe tasks > saved-commands.obi.json
ob invoke saved-commands.obi.json listTasks
```

The saved commands use the absolute path to the original file. Edits to that
file count on the next call. A direct `ob tasks list-tasks` follows the
current shortcut. Moving the shortcut leaves the saved commands pointing
at the original file. If that file disappears, the saved call fails.

A breaking upgrade can add a built-in command with the same name as a saved
shortcut. In that case `ob` stops before either runs. Use the full path or
address directly. Add a shortcut under a free word, verify it, then remove
the conflicting shortcut. See the [practice example](docs/getting-started.md#give-it-a-shortcut).

## What this build supports

Use `ob --version` to see the build and the specification revision it applies.
Run `ob kind` to list the kinds available locally. This version includes nine built-in kinds:

| Source | Kind | What you can do |
| --- | --- | --- |
| Swagger and OpenAPI | `local.openapi-2.0.r4`, `local.openapi-3.0.r4`, `local.openapi-3.1.r4`, `local.openapi-3.2.r5` | Import an API description and call HTTP operations. |
| Usage | `local.usage-7.7.r2` | Run [command-line programs](docs/command-line-programs.md) on this machine. |
| MCP | `local.mcp.r1` | Call an MCP server at an address or start it locally. |
| Operation graph | `local.operation-graph.r1` | [Combine operations](docs/operation-graphs.md) from the same document. |
| JSON literal | `local.json-literal.r1` | Return a fixed value stored in the binding. |
| JSONata | `local.jsonata.r2` | Evaluate an expression once after input ends. |

See [values and expressions](docs/values-and-expressions.md) for examples, including how one array differs from two separate inputs.

For an MCP tool that takes `arguments`, `--input '{"x":1}' --input '{"y":2}'`
supplies both fields to a single call. Repeating a field refuses the call,
even if the values agree. Supply a whole list as one value for a single
member. A URI template has its own rule. Repeated definitions must agree
after conversion and before expansion. These mappings wait for clean input
completion. A later failure can leave earlier progress visible.

Register other tools with `ob provider add`. Importing a 3.2 description
selects `local.openapi-3.2.r5` automatically. It returns one value per record
for NDJSON and other sequence responses. A 3.0 or 3.1 binding can request
the same behavior. See [sequence responses and migration from the retired
`local.openapi-3.2.r3`](docs/openapi-3.2-r4.md).

## Editing and checking a document

Use `ob source add`, `ob source pull` and `ob merge` to bring content into a
document. For additions or renames, edit the JSON directly or use a script
such as `jq`. Run `ob validate` to locate broken references by line and column.
`ob help obi` shows how to write an operation, example, binding or dependency
and how to rename a part by hand.

### Request and response mapping

Swagger, OpenAPI and Usage bindings place whole values, named members and constants. For example, `"input":{"body":{"whole":true}}` sends the given value as the request body. With a JSON response, `"output":{"pointer":"/id"}` returns its ID. A missing member fails after the request. A present null stays null. Check the receiver before deciding whether to try again.

An older binding that computes a value needs a migration. Keep the old file and review the operation's promise, each possible receiver and the values it may see. Use a separate operation for computation, then connect it through a graph. Check permission for every operation. A later failure can follow completed work. A single evaluation after input ends cannot replace a calculation that produced results while a stream remained open.

A binding names its body's media type in `media` where the type decides what the request does and the description leaves it open. Examples are a PATCH that declares a sole `*/*` or JSON Patch beside JSON Merge Patch, a POST that declares JSON Patch beside text, and in OpenAPI 3.2 a QUERY that declares two types. [docs/patch-media.md](docs/patch-media.md) lists the cases, which checks report a type a refresh withdrew, and how to update a binding.

Standalone JSONata uses the number model of JSONata 2.2.2 from the start of evaluation. Even a plain projection can change a large integer. Place identifiers directly when they must stay exact. See the [standalone behavior](https://github.com/openbindings/openapi/blob/252ab997ce16df0d26538666063cd3cb458236b2/crates/openbindings-jsonata/README.md#standalone-behavior), [evaluator limits](https://github.com/openbindings/openapi/blob/252ab997ce16df0d26538666063cd3cb458236b2/crates/bounded-jsonata/README.md) and [component notices](https://github.com/openbindings/openapi/blob/252ab997ce16df0d26538666063cd3cb458236b2/crates/bounded-jsonata/THIRD-PARTY-NOTICES.txt) for the implementation bundled here.

`$base64encode` takes a byte string on every host. For example, `$base64encode("¬")` returns `"rA=="`. The euro sign in `$base64encode("€")` is outside the byte range, so the call fails. If you need UTF-8, encode the text into bytes explicitly before this step.

### Validation and invocation

`ob validate` checks conformance. With `--examples` it also checks the examples, and with `--operation` the values you give against that operation's schemas. With `--kinds`, it checks source and binding data against the schemas of their kinds. A kind that `ob` finds no schemas for gives no verdict. `ob show <obi> [<part>]` shows a document, or one part of it in full. `ob get <address> [<file>]` saves a published document exactly as it was served, and says which servers and programs its calls lead to.

`ob invoke` routes the supplied JSON values and prints each output as it arrives. It does not check the values against the operation's schemas. A binding can still refuse an input it cannot map or send. A completed call does not establish that a value meets the declared contract.

To require a passing check, validate the exact values you plan to use. For example, given a file containing one request and a binding that returns at least one value, a shell script can check the input, invoke, and check the output in sequence.

```sh
ob validate tasks.obi.json --operation createTask --input @request.json &&
  ob invoke tasks.obi.json createTask --input @request.json > response.json &&
  ob validate tasks.obi.json --operation createTask --output @response.json
```

Keep the OBI and request file unchanged between steps. Inspect the validation report for a missing schema or an inconclusive result. A failed output check cannot undo a request. A failed call may already have produced some outputs.

`ob invoke --context @FILE` reads binding context from a file, and `--context -` reads it from stdin. Binding context gives the selected binding information beyond the document's declarations and the operation's input and output values, such as a credential for the service. The binding's source kind interprets it. Some bindings need context to proceed, and others need none.

Ordinary validation and `--native` use the same
[0.2 rules](https://github.com/openbindings/spec/tree/3d58b8da34b8c6ee396778588bc609eaec3d394a).
Names can be any nonempty string. An identifier can repeat on one operation.
Local reference fragments need no flags. Use `ob validate file.json --native -F json`
for completeness, contradictions and reference chains or to register external
resources. An unavailable resource can leave validation undetermined (exit 4).
See `ob help native` for registration and command limits.

## Command families

| Area | Commands |
| --- | --- |
| Documents | `init`, `get`, `show`, `validate`, `compat`, `merge`, `bundle`, `fmt` |
| Sources | `source` (`add`, `pull`) |
| Using a service | `invoke`, `describe`, `context` (`set`, `list`, `remove`), `list`, `shortcut` (`add`, `remove`) |
| This installation | `kind`, `provider` (`add`, `list`, `remove`) |
| Shell and help | `completion`, `ob help obi`, `ob help documents`, `ob help commands`, `ob help exit-codes`, `ob help output`, `ob help interfaces`, `ob help programs` |

Run `ob provider list` for local registrations and `ob kind <kind>` for
selection, including built-in support. With `ob provider add --job pull`,
ob saves a copy of the provider's document. Fetching a URL can contact
the publisher. Looking up support can contact registered tools before a
pull. A source check can send source data and a pull can send the whole
OBI. See `ob help delegation` for ranking and access.

Switch scripts from `ob delegate` to `ob provider`. Saved registrations,
preferences and version 1 report fields keep their existing meaning.
If you have a shortcut named `provider`, use the original file path or
the full URL from your own trusted record. The displayed address can
omit the query. Verify the new shortcut under a different word before
removing the old one.

`ob describe` includes the operations ob consumes as well as the commands
it offers. A dependency names a use and grants no permission. The command
view of a file omits an operation consumed without a binding. An operation
with a binding remains visible even if it is also consumed.

Use `ob <command> -h` for a summary and `ob help <command>` or
`ob <command> --help` for the full page: the intended workflow, options,
examples and exit status. Removed commands such as `ob operation add`,
`ob patch` and `ob schema bundle` print a hint naming their replacement.

## Reading the test cases

The [CLI journeys](tests/journeys/README.md) follow complete workflows.
The [refusal catalog](tests/refusals/README.md) checks what the caller sees
when a command cannot proceed. For the copied [operation graph cases](crates/graph/tests/cases-2/),
read the [original cases and related rules](https://github.com/openbindings/spec/blob/f95291b86c5a0326961862a146fa5cab2c42f30c/binding-specs/operation-graph/cases-2/README.md)
together. Relative links in the copied README refer to that specification tree.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for checks and branching, and the
[Rust surface notes](docs/rust-command-surface.md) for where commands and their
help are written, and how to change them.

The Go CLI released as 0.1.0 remains available from the `v0.1.0` tag and
release. It is not maintained.
