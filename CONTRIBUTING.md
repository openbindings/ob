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

Some process tests open ephemeral loopback listeners: one verifies that a
placeholder does not contact a supplied URL, and `ob validate`'s tests serve
documents to it. Run the tests in an environment that permits loopback
sockets; the tests must not silently skip those assertions. Nothing else uses
the network; the SDK is a git dependency that Cargo fetches and locks.

After changing a dependency or `Cargo.lock`, run `python3 tools/attribution.py`
(Python 3.11 or later) and commit `DEPENDENCIES.json` and
`THIRD-PARTY-NOTICES.txt`. CI runs it with `--check`. A
package whose archive lacks its own license terms fails until its upstream
text, from the commit it was published from, is stored in
`tools/attribution/retrieved`.

The Rust command tree lives in `src/commands/`, generated from the project's
CLI design draft and its help pages (see [the surface notes](docs/rust-command-surface.md));
`src/commands/mod.rs`, `src/syntax.rs` (argument-only rules) and `src/main.rs`
(one placeholder dispatch boundary) are written by hand. The frozen surface in
`tests/fixtures/surface.json` is test evidence, not a runtime schema or an
authority over future design: a change to the surface is a change to the
draft, regenerated here.

For this phase, keep the operational commands other than `ob validate`
explicit placeholders. Do not make a
stub print a successful-looking result, read a credential store, load documents,
or start a service. Implementation phases will replace placeholders one job at
a time, with real consumer tests and matching capability documentation.

CI runs formatting, Clippy, tests, release builds, and release-binary smoke
checks on Linux, macOS, and Windows. One Ubuntu job runs
`cargo deny check advisories`, which fails on a known vulnerability or a yanked
version in `Cargo.lock`; `deny.toml` holds the policy. The required `ci` result
fails if any mandatory job fails, is cancelled, or is skipped. CI needs only
this repository, its locked Cargo dependencies and the public RustSec
advisories; it does not check out Go SDKs or trigger a project-wide integration
run.

A test marked `#[ignore]` is opt-in, and its reason says what it needs, most
often a loopback socket. CI runs every one on each system it compiles for,
except those its "Run every opt-in test on loopback" step names with the reason
they stay out. A new one that needs only loopback joins by itself. Add one that
needs a real account, credential store or network to that step's skip list, with
its reason in the comment above the step. One test writes to the real credential
store, so skip it here too:

```sh
cargo test --locked --workspace -- --ignored --skip native_credential_store_ --test-threads=4
```

## Architecture and releases

The CLI does not include a terminal UI (TUI). Terminal commands remain native
CLI experiences. Domain behavior will use the maintained SDK, optional
companions, and binding-kind adapters as appropriate; protocol engines and
application policy do not belong in the SDK core.

[RELEASING.md](RELEASING.md) records the publication hold and the work required
before a Rust release. The Cargo package remains unpublished (`publish = false`),
and the Go release workflow and GoReleaser configuration are retired.
