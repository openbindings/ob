# OpenBindings CLI (`ob`)

This Rust build checks, compares, pulls into and invokes OpenBindings interface documents (OBIs). It includes four built-in previews, `local.openapi-3.2.r4`, `local.openapi-3.1.r3`, `local.openapi-3.0.r3` and `local.openapi-2.0.r3`, for their respective OpenAPI and Swagger 2.0 descriptions and the HTTP APIs they describe, and can register other tools for jobs with `ob delegate add`. A 3.2 description gets `local.openapi-3.2.r4` automatically, which gives one value per record of an NDJSON or other sequence response. [docs/openapi-3.2-r4.md](docs/openapi-3.2-r4.md) explains it and how to move old development files from the retired `local.openapi-3.2.r3`. `ob --version` prints the build's version with the OpenBindings release and revision it applies, and `ob kind` lists the kinds this installation supports.

ob does what needs OpenBindings, and you edit the file: ob has no command that adds, renames or removes a part of a document. Write a document in your editor, or change it from a script with `jq`, and `ob validate` checks the result, naming each reference left behind with its line and column. `ob help obi` shows the smallest operation, example, binding and dependency, and how to rename a part by hand.

Use `ob source receivers orders.obi.json orders -F json` to inspect provider-initiated callbacks and webhooks in an embedded OpenAPI 3.x description. The [report](schemas/reports/1/source-receivers.json) separates declarations, methods and unresolved sites. Its indices apply to this reading only. An exit status of 4 with a report means discovery is partial. References under webhook names beginning with `x-` can be deferred even when the target exists. The command never invokes, fetches or edits. It leaves schema compatibility and dependency proposals unassessed.

The OpenAPI previews accept JSONata strings for `input`, `output` and `failure` alongside the existing maps. `ob validate --kinds` and `ob invoke --preflight` check syntax. They cannot predict evaluation over a particular input or response. If a response expression fails, the request has already been sent. Check its effect before retrying. Source pull leaves expression mappings unassessed for manual review.

A PATCH binding names its body's media type in `media` where the description leaves it open, such as a sole `*/*` or JSON Patch beside JSON Merge Patch. [docs/patch-media.md](docs/patch-media.md) lists the cases, which checks report a type a refresh withdrew, and how to update a binding.

The adapter includes a compiled JSONata evaluator. See its [JSONata compatibility and limits](https://github.com/openbindings/openapi/blob/13e5013a02711ab49ead117eda9425b61726ad09/crates/openbindings-jsonata/README.md), [bill of materials](https://github.com/openbindings/openapi/blob/13e5013a02711ab49ead117eda9425b61726ad09/crates/openbindings-jsonata/BILL-OF-MATERIALS.json) and [third-party notices](https://github.com/openbindings/openapi/blob/13e5013a02711ab49ead117eda9425b61726ad09/crates/openbindings-jsonata/THIRD-PARTY-NOTICES.txt).

`ob validate` checks conformance, examples, and values against operation schemas. With `--kinds`, it checks source and binding data against the matching descriptor. An unavailable descriptor gives no verdict. `ob show <obi> [<part>]` shows a document, or one part of it in full.

`ob invoke` routes the supplied JSON values and prints each output as it arrives. It does not check the values against the operation's schemas. A binding can still refuse an input it cannot map or send. A completed call does not establish that a value meets the declared contract.

To require a passing check, validate the exact values you plan to use. For example, given a file containing one request and a binding that returns at least one value, a shell script can check the input, invoke, and check the output in sequence.

```sh
ob validate tasks.obi.json --operation createTask --input @request.json &&
  ob invoke tasks.obi.json createTask --input @request.json > response.json &&
  ob validate tasks.obi.json --operation createTask --output @response.json
```

Keep the OBI and request file unchanged between steps. Inspect the validation report for a missing schema or an inconclusive result. A failed output check cannot undo a request. A failed call may already have produced some outputs.

`ob invoke --context @FILE` reads binding context from a file, and `--context -` reads it from stdin. Binding context gives the selected binding information beyond the document's declarations and the operation's input and output values, such as a credential for the service. The binding's source kind interprets it. Some bindings need context to proceed, and others need none.

Ordinary validation and `--native-draft` use the same
[0.2 rules](https://github.com/openbindings/spec/tree/7f9d9b6980325d4ad90e7696ff857af7a2d15cf2).
Names can be any nonempty string. An identifier can repeat on one operation.
Local reference fragments need no flags. Use `ob validate file.json --native-draft -F json`
for completeness, contradictions and reference chains or to register external
resources. An unavailable resource can leave validation undetermined (exit 4).
See `ob help native` for registration and command limits.

## Try the surface

With [Rust and Cargo](https://www.rust-lang.org/tools/install) installed:

```sh
cargo run --locked -- --help
cargo run --locked -- source add --help
cargo run --locked -- source pull -h
cargo run --locked -- invoke --help
cargo run --locked -- completion zsh
cargo run --locked -- validate tests/fixtures/validate/draft.obi.json
```

`rust-toolchain.toml` pins the toolchain. The SDK and the OpenAPI client, whose native companion is the built-in transport, are dependencies at pinned Git revisions. ob builds and is tested on Linux, macOS and Windows.

```sh
cargo build --locked --release
./target/release/ob --help
```

To start a document, write it and check it, run

```sh
./target/release/ob init tasks.obi.json --name Tasks
# add "createTask": {} under operations in your editor
./target/release/ob validate tasks.obi.json
./target/release/ob show tasks.obi.json createTask
```

## Command families

| Area | Commands |
| --- | --- |
| Documents | `init`, `show`, `validate`, `compat`, `merge`, `bundle`, `fmt` |
| Sources | `source` (`add`, `pull`) |
| Using a service | `invoke`, `context` (`set`, `list`, `remove`) |
| This installation | `kind`, `delegate` (`add`, `list`, `remove`) |
| Shell and help | `completion`, `ob help obi`, `ob help documents`, `ob help exit-codes`, `ob help output`, `ob help interfaces` |

Use `ob <command> -h` for a summary and `ob help <command>` or
`ob <command> --help` for the full page: the intended workflow, options,
examples and exit status. Removed commands such as `ob operation add`,
`ob patch` and `ob schema bundle` print a hint naming their replacement.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for checks and branching, and the
[Rust surface notes](docs/rust-command-surface.md) for where the surface comes
from (the project's CLI design draft and its generator), the current checks,
and the path to handlers.

The Go CLI released as 0.1.0 remains available from the `v0.1.0` tag and
release. It is not maintained.
