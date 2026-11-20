# OpenBindings CLI (`ob`)

Rust is the maintained CLI implementation on `release/0.2`, the repository
default and integration branch. This checkout implements document and part
commands on the maintained Rust SDK. Use `ob operation add`
to declare a capability and `ob operation example add` to add a named sample.
Their [help pages](HELP.md) include examples. Commands awaiting implementation
print a message to stderr and exit **3**.

`ob validate` checks documents against the rules of OpenBindings 0.2, values
against an operation's input and output schemas, and a document's examples,
from files, standard input or an origin's published document (HTTP Discovery).
With `--kinds`, each source and binding in a conformant document gets no verdict
because this build has no kind providers. A URL is read only as an origin.

This is a source preview, not a released CLI or a working replacement for the
Go implementation. It does not yet invoke operations, manage credentials, or
start servers. Installing the existing Homebrew or Go release does not install
this Rust preview.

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

`rust-toolchain.toml` pins the toolchain. Go and sibling SDK checkouts are not
needed to build the Rust binary. To run it directly:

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
| Parts of a document | `operation` (`list`, `show`, `add`, `example add`, `rename`, `remove`), `binding` (`list`, `show`, `add`), `dependency` (`list`, `show`), `schema` (`list`, `show`, `rename`, `remove`, `bundle`) |
| Sources | `source` (`list`, `show`, `add`, `pull`, `rename`, `remove`) |
| Using a service | `fetch`, `invoke`, `context` (`set`, `list`, `show`, `remove`) |
| This installation | `kind` (`list`, `describe`), `delegate` (`jobs`, `add`, `set`, `remove`, `list`, `show`, `resolve`), `describe` |
| Shell and help | `completion`; `ob help documents`, `ob help exit-codes`, `ob help output` |

Use `ob <command> -h` for a summary and `ob help <command>` or
`ob <command> --help` for the full page: the intended workflow, options,
examples and exit status. Help for commands awaiting implementation describes
their intended behavior. Removed commands such as `ob synthesize` and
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
