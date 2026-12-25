# Contributing to ob

## Workflow

Resolve the current integration branch from the
[project repository catalog](https://github.com/openbindings/project/blob/main/repositories.json)
and its [working loop](https://github.com/openbindings/project/blob/main/working-loop.json).
The current destination for `ob` is **`release/0.2`**, not `main`.

1. Refresh the remote and create a feature branch from the declared integration
   ref, using a clean worktree when another checkout has ongoing work.
2. Implement and run the checks for the affected implementation.
3. Commit, push, and open a PR against the declared integration ref.
4. Squash-merge after review and the required checks pass. A source merge does
   not authorize a tag, publication, or deployment.

## Rust command surface

The Rust toolchain is pinned in `rust-toolchain.toml`. No Go toolchain or
neighboring SDK checkout is required for these commands:

```sh
cargo fmt --all -- --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release
```

Some process tests open loopback listeners, which serve documents, descriptions
and API responses to the command under test. Most take a free port. The journey
tests and the refusal replay use fixed ones between 19900 and 19990, so a test
that cannot bind may have met another program there. Run the tests in an
environment that permits loopback sockets; the tests must not silently skip
those assertions. Nothing else uses the network; the SDK, `openapi` and
`openapi-client` are git dependencies that Cargo fetches and locks.

The guides in `docs` show commands and what they print. CI runs them on macOS and
Linux. To do the same, build the release binary and run
`python3 tests/guides/check.py target/release/ob`. It lists what it leaves out.

After changing a dependency or `Cargo.lock`, run `python3 tools/attribution.py`
(Python 3.11 or later) and commit `DEPENDENCIES.json` and
`THIRD-PARTY-NOTICES.txt`. CI runs it with `--check`. A
package whose archive lacks its own license terms fails until its upstream
text, from the commit it was published from, is stored in
`tools/attribution/retrieved`.

`crates/usage-reader/src/guest.wasm` is compiled from `crates/usage-reader/guest`,
which has its own `Cargo.lock`. After changing either, or `src/facts.rs` beside the
module, run `python3 crates/usage-reader/guest/build.py`, then
`python3 tools/attribution.py`. With `--check` the first only compares, which
confirms that the committed module is what its source and lock file build. Rust's
output also depends on the host, so do both on an Apple silicon Mac, as CI does.
CI also reads that lock file for license notices and advisories.

To change the Rust release:

1. Change `channel` in `rust-toolchain.toml` and install that toolchain.
2. Move `crates/usage-reader/rust-<old>` to `rust-<new>`, and replace the
   `COPYRIGHT-library.html` in it with the file from
   `$(rustc --print sysroot)/share/doc/rust/`. It holds the notices of the
   standard library, which is part of `ob` and of `guest.wasm`. The archive and
   the crate carry it, and staging an archive fails without it.
3. Build the module and write the notices again, as described above.
4. Run `python3 tools/test_packages.py`.

The Rust command tree and its help pages live in `src/commands/`, with
argument-only rules in `src/syntax.rs` and the dispatch from each command to its
handler in `src/main.rs`. [The surface notes](docs/rust-command-surface.md) say
how to change them. The frozen surface in `tests/fixtures/surface.json` is test
evidence, not a runtime schema or an authority over future design: change it
with the page it records.

Every command in the surface has a working handler. Add a command together with
its handler, tests that run it as a user does, and matching documentation. Do
not add a stub that prints a successful-looking result.

CI runs formatting, Clippy, tests, release builds, and release-binary smoke
checks on Linux, macOS, and Windows. One Ubuntu job runs
`cargo deny check advisories licenses sources`, which fails on a known
vulnerability, a yanked version, or a license or a source that `deny.toml` does
not allow, in either `Cargo.lock`. The required `ci` result
fails if any mandatory job fails, is cancelled, or is skipped. CI needs only
this repository, its locked Cargo dependencies and the public RustSec
advisories; it does not check out Go SDKs or trigger a project-wide integration
run.

A test marked `#[ignore]` is opt-in, and its reason says what it needs, most
often a loopback socket. CI runs every one on each system it compiles for,
except those its "Run every opt-in test on loopback" step names with the reason
they stay out. A new one that needs only loopback joins by itself. Add one that
needs a real account, credential store or network to that step's skip list, with
its reason in the comment above the step. The `native_credential_store_` tests
write to the system's real credential store, and one of them locks it. CI steps
of their own run them on each system. The `a_volume_without_the_newer_rename_`
tests need volumes that CI makes on Windows. Skip both on your own machine:

```sh
cargo test --locked --workspace -- --ignored --skip native_credential_store_ --skip a_volume_without_the_newer_rename_ --test-threads=4
```

## Architecture and releases

The CLI does not include a terminal UI (TUI). Terminal commands remain native
CLI experiences. Domain behavior uses the maintained SDK, optional
companions, and binding-kind adapters as appropriate; protocol engines and
application policy do not belong in the SDK core.

[RELEASING.md](RELEASING.md) records the publication hold and the work required
before a Rust release. The Cargo package remains unpublished (`publish = false`),
and the Go release workflow and GoReleaser configuration are retired.
