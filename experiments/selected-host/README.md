# Selected-host experiment

One generic host binary, `host13`, runs three unrelated applications. An
application is selected by its OBI and a trusted config file. The host itself
is not changed, rebuilt or configured in any other way between them.

```
host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE   < input > output
```

This is an experiment. It adds no `ob` command, SDK API, protocol or package.

| Path | Contents |
| --- | --- |
| [`host/`](host/README.md) | The Rust host: config, registry, bounded pipe transport |
| [`apps/`](apps/README.md) | The validation and refund suppliers, and their tests through the host |
| [`catalogue/`](catalogue/README.md) | A library catalogue in Python that shares no code with the others |
| `reference/validate/`, `reference/refund/` | The native implementations, OBIs and fixtures that `apps/` depends on by path |

Each Rust crate is its own workspace with its own `Cargo.lock`, so the root
`ob` workspace does not build or test them. Each pins the public SDK,
`https://github.com/openbindings/sdk`, at
`66da8938172255bffb37c5f169bd85c0f2575b9c`.

## Run

Needs macOS or Linux, Rust 1.88 or later (the host uses `let` chains), and
Python 3.9 or later. The first build fetches the SDK pin and crates.

From the `ob` repository root, test and build the host once:

```sh
cd experiments/selected-host
cargo test --locked --manifest-path host/Cargo.toml --target-dir host/target
cargo build --locked --manifest-path host/Cargo.toml --target-dir host/target
export HOST13="$PWD/host/target/debug/host13"
```

Then run all three applications through that binary:

```sh
# validation
cargo test --locked --manifest-path apps/Cargo.toml --test validation -- --test-threads=1
# refund, including concurrent calls and what a provider can see
cargo test --locked --manifest-path apps/Cargo.toml --test refund --test extra -- --test-threads=1
# catalogue
python3 -I catalogue/run.py "$HOST13"
```

The commands can be repeated in any order. The `apps/` tests fail, rather than
skip, when `HOST13` is unset or relative. One validation test is ignored by
default because it needs a built `ob`; see [`apps/README.md`](apps/README.md#tests).

The two supplier implementations also have their own tests, without the host:

```sh
cargo test --locked --manifest-path reference/validate/Cargo.toml
cargo test --locked --manifest-path reference/refund/Cargo.toml
```

## Assumptions

- **The config is trusted, and so are the programs it names.** It alone
  authorizes a program, its arguments, an exposure name and an operation. The
  OBI, stdin, environment and `PATH` authorize nothing.
- **Providers are direct children.** The host starts one program per call with
  an empty environment, in `/`, and stops only that process. Descendants are
  not tracked. This is not a sandbox: a provider has the user's own file and
  network access.
- **Framing belongs to the application.** The host carries bytes and an exit
  status. It checks that the OBI conforms and declares the operation, but does
  not check values against the OBI's schemas.
- **EOF is not a commit signal.** If the host is killed outright, a provider
  can see EOF after a partial input. A provider with side effects needs its own
  completeness check.

## Synthetic limits

- All data is synthetic: tokens and credentials are test strings, payments are
  lines in a local ledger file, approval is a simulated service on
  `127.0.0.1`, and library holdings are fixtures.
- Refund idempotency holds for one state directory on one local filesystem. A
  refund process killed while holding a key leaves the key held.
- The host is a one-shot POSIX process. It is not a daemon, and `pipe::run` is
  not ready to embed in a long-lived process.
- Three applications show that the same binary can serve different shapes. They
  do not show production security, performance or portability.

The subdirectory READMEs list the remaining gaps.

## Next step: shared modules in the `ob` workspace

A separate change to the root workspace's `crates/` takes the other half of the
question: what an application can link instead of running as a process. It
shares the code behind the real CLI's validation and dependency comparison, and
adds a second, in-process consumer of each:

| Reusable functions | Second consumer |
| --- | --- |
| `crates/validate` (`ob-validate`) | `crates/validate-host` |
| `crates/compat` (`ob-compat`) | `crates/compat-host` |

With that change in place, run from the `ob` repository root:

```sh
cargo test --locked --workspace --test validate_embedding --test dependency_answer
```

- **Reusable functions** decide something about bytes or documents and return
  typed values: admission limits, conformance, failing examples, whether a
  candidate serves a dependency.
- **Host policy** stays with each host: which application is selected, what is
  exposed, how input is read, output wording, exit statuses, timeouts, and
  which processes may run.

Nothing in this directory depends on those crates, and they do not depend on
it. They are private to the workspace (`publish = false`) and pin the same SDK
revision. Neither change commits to a public API or to packaging.
