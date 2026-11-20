# OpenBindings CLI (`ob`)

This Rust build reads, edits, compares and invokes OpenBindings interface documents. It includes the `example.openapi@1` provider and can register additional providers with `ob delegate add`. Run `ob describe` for the build identity and `ob kind list` for the providers available to this installation.

Use `ob operation add` to declare a capability, `ob operation example add` to add a named sample, `ob schema add` to name a schema and `ob dependency add` to declare a consumption point. The checked-in manuals cover [operation authoring](docs/help/operation-add.md) and [schema and dependency authoring](docs/help/schema-and-dependency-add.md).

`ob validate` checks conformance, examples, and values against operation schemas. With `--kinds`, it checks source and binding data against the matching descriptor. An unavailable descriptor gives no verdict. For validate, a URL names an origin for HTTP Discovery.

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

`rust-toolchain.toml` pins the toolchain. The SDK dependencies use a pinned Git revision. This integration checkout also requires the staged OpenAPI client at `../in20/openapi-client` for the built-in transport.

```sh
cargo build --locked --release
./target/release/ob --help
```

To start a document, add its first operation and check it, run

```sh
./target/release/ob init tasks.obi.json --name Tasks
./target/release/ob operation add tasks.obi.json createTask
./target/release/ob validate tasks.obi.json
```

## Command families

| Area | Commands |
| --- | --- |
| Documents | `init`, `show`, `validate`, `diff`, `compat`, `merge`, `patch`, `fmt` |
| Parts of a document | `operation` (`list`, `show`, `add`, `example add`, `rename`, `remove`), `binding` (`list`, `show`, `add`), `dependency` (`list`, `show`, `add`), `schema` (`list`, `show`, `add`, `rename`, `remove`, `bundle`) |
| Sources | `source` (`list`, `show`, `add`, `pull`, `rename`, `remove`) |
| Using a service | `fetch`, `invoke`, `context` (`set`, `list`, `show`, `remove`) |
| This installation | `kind` (`list`, `describe`), `delegate` (`jobs`, `add`, `set`, `remove`, `list`, `show`, `resolve`), `describe` |
| Shell and help | `completion`, `ob help obi`, `ob help documents`, `ob help exit-codes`, `ob help output` |

Use `ob <command> -h` for a summary and `ob help <command>` or
`ob <command> --help` for the full page: the intended workflow, options,
examples and exit status. Removed commands such as `ob synthesize` and
`ob kind check` print a hint naming their replacement.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for checks and branching, and the
[Rust surface notes](docs/rust-command-surface.md) for where the surface comes
from (the project's CLI design draft and its generator), the current checks,
and the path to handlers.

The complete Go implementation is preserved on
[`legacy/go-cli`](https://github.com/openbindings/ob/tree/legacy/go-cli), outside
the maintained source tree. Its commands and capability claims describe that
historical implementation. See [the preservation record](docs/legacy-go.md)
for exact revisions, original documentation, and recovery instructions.
The historical surface-lab branch also remains unchanged.
