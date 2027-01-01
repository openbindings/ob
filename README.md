# OpenBindings CLI (`ob`)

Turn a service description into commands you can inspect and run. With
[`ob`](docs/getting-started.md), you can pull operations from a source, save
them in an OpenBindings interface document (OBI), check the document and
call an operation by name.

**This branch builds the unreleased Rust CLI for 0.2.** To try it without
contacting a service, [build the binary](#build-and-try-it) and
[import the Tasks example](#explore-a-source-with-pull). The result is a
local file you can open in an editor or [use as a command](#use-a-document-as-a-command).

## Build and try it

ob 0.2 is not released, so build it from source. Homebrew and the GitHub
release page give you 0.1.0, which has different commands.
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
Run `ob kind` to list the kinds available locally. The eight built-in previews are:

| Source | Kind | What you can do |
| --- | --- | --- |
| Swagger and OpenAPI | `local.openapi-2.0.r3`, `local.openapi-3.0.r3`, `local.openapi-3.1.r3`, `local.openapi-3.2.r4` | Import an API description and call HTTP operations. |
| Usage | `local.usage-7.7.r1` | Run [command-line programs](docs/command-line-programs.md) on this machine. |
| MCP | `local.mcp.r1` | Call an MCP server at an address or start it locally. |
| Operation graph | `local.operation-graph.r1` | [Combine operations](docs/operation-graphs.md) from the same document. |
| JSON literal | `local.json-literal.r1` | Return a fixed value stored in the binding. |

Register other tools with `ob delegate add`. Importing a 3.2 description
selects `local.openapi-3.2.r4` automatically. It returns one value per record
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

The OpenAPI previews accept JSONata strings for `input`, `output` and `failure` alongside the existing maps. `ob validate --kinds` and `ob invoke --preflight` check syntax. They cannot predict evaluation over a particular input or response. If a response expression fails, the request has already been sent. Check its effect before retrying. Source pull leaves expression mappings unassessed for manual review.

A binding names its body's media type in `media` where the type decides what the request does and the description leaves it open. Examples are a PATCH that declares a sole `*/*` or JSON Patch beside JSON Merge Patch, a POST that declares JSON Patch beside text, and in OpenAPI 3.2 a QUERY that declares two types. [docs/patch-media.md](docs/patch-media.md) lists the cases, which checks report a type a refresh withdrew, and how to update a binding.

The adapter includes a compiled JSONata evaluator. See its [JSONata compatibility and limits](https://github.com/openbindings/openapi/blob/f3952af617e894fc6a5671f3200d40ed47bc012f/crates/openbindings-jsonata/README.md), [bill of materials](https://github.com/openbindings/openapi/blob/f3952af617e894fc6a5671f3200d40ed47bc012f/crates/openbindings-jsonata/BILL-OF-MATERIALS.json) and [third-party notices](https://github.com/openbindings/openapi/blob/f3952af617e894fc6a5671f3200d40ed47bc012f/crates/openbindings-jsonata/THIRD-PARTY-NOTICES.txt).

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
[0.2 rules](https://github.com/openbindings/spec/tree/424df1ab89a2092d27be92c62ec532baa7e278ae).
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
| This installation | `kind`, `delegate` (`add`, `list`, `remove`), `runtime` (`register`, `list`, `show`, `describe`, `remove`, `expose`, `unexpose`, `update`, `restore`; a preview) |
| Shell and help | `completion`, `ob help obi`, `ob help documents`, `ob help commands`, `ob help exit-codes`, `ob help output`, `ob help interfaces`, `ob help programs` |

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
