# OpenBindings CLI (`ob`)

This Rust build checks, compares, pulls into and invokes OpenBindings interface documents (OBIs). It includes the built-in `example.openapi@1` kind, a preview, and can register other tools for jobs with `ob delegate add`. `ob --version` prints the build's version with the OpenBindings release and revision it applies, and `ob kind` lists the kinds this installation supports.

ob does what needs OpenBindings, and you edit the file: ob has no command that adds, renames or removes a part of a document. Write a document in your editor, or change it from a script with `jq`, and `ob validate` checks the result, naming each reference left behind with its line and column. `ob help obi` shows the smallest operation, example, binding and dependency, and how to rename a part by hand.

`ob validate` checks conformance, examples, and values against operation schemas. With `--kinds`, it checks source and binding data against the matching descriptor. An unavailable descriptor gives no verdict. `ob show <obi> [<part>]` shows a document, or one part of it in full.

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

`rust-toolchain.toml` pins the toolchain. The SDK and the OpenAPI client, whose native companion is the built-in transport, are dependencies at pinned Git revisions. ob builds and is tested on Linux and macOS; Windows is not supported yet (see `RELEASING.md`).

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

The complete Go implementation is preserved on
[`legacy/go-cli`](https://github.com/openbindings/ob/tree/legacy/go-cli), outside
the maintained source tree. Its commands and capability claims describe that
historical implementation. See [the preservation record](docs/legacy-go.md)
for exact revisions, original documentation, and recovery instructions.
The historical surface-lab branch also remains unchanged.
