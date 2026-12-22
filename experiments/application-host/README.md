# Application-host experiment

Can one built `ob` serve both its own toolkit and an application written after
the build, selected by files alone? This overlay is a prototype that tests it.

It is a development checkpoint, not a feature. Nothing here is compiled, tested
or shipped by an ordinary `ob` build: the code is an overlay to apply to a
disposable checkout, and even there it needs `--cfg ob_host_trial`. It is not
production ready and commits `ob` to no syntax, file format or API.

| Path | Contents |
| --- | --- |
| `main.patch` | The hook in `src/main.rs`, made against public commit `eb943e7` |
| `overlay/src/host_trial/app.rs` | Selection and calls; also compiled into the test as an in-process embedding |
| `overlay/src/host_trial/natives.rs` | The compiled-in implementations and the toolkit's own authority |
| `overlay/src/host_trial/mod.rs` | The terminal edge: files, arguments, help, output, exit status |
| `overlay/tests/host_trial.rs` | Tests of the executable and the embedding |
| `replay.py` | A separate adversarial replay against the built executable |

## Model

Three parties each hold one thing, and none can stand in for another:

- The **OBI** declares operations and describes them. It grants nothing.
- The **authority** is a separate trusted JSON file. It says which operations
  are exposed, under what command name, and by which implementation.
- The **executable** fixes which implementations exist.

The two files are admitted together or refused together. Help and dispatch both
use the admitted rows, so what is listed is what can run. A refused selection
runs nothing and never falls back to the toolkit.

## Private syntax

This is a test harness, not a proposal for `ob`'s command line:

```text
ob --host-trial -- <command>...                    the compiled-in toolkit
ob --host-trial <obi> <authority> -- <command>...  a local application
```

The marker counts only as the first argument. Each command takes one input, a
local path or `-`. An authority is exactly this shape:

```json
{"expose": [{"name": "words", "operation": "countWords", "native": "text.count-words"}]}
```

`operation` is an exact key of the OBI, not an alias. The permitted `native` IDs
are `ob.validate-document`, `text.count-words`, `text.count-word-starts` and
`text.sort-lines`.

## Replay

Needs macOS or Linux, Python 3, and a Rust toolchain that meets the root
`Cargo.toml`, with the locked dependencies already cached (`cargo fetch
--locked`, while online). Run from the repository root of a fresh, disposable
checkout, since this changes `src/` and `tests/`. Stop at the first failure.

```sh
git apply --check experiments/application-host/main.patch
git apply experiments/application-host/main.patch
cp -R experiments/application-host/overlay/. .

export RUSTFLAGS='--cfg ob_host_trial --check-cfg=cfg(ob_host_trial)'
cargo test --locked --offline --test host_trial
cargo clippy --locked --offline --bin ob --test host_trial -- -D warnings
python3 -I experiments/application-host/replay.py "${CARGO_TARGET_DIR:-target}/debug/ob" --strict
unset RUSTFLAGS
```

`cargo test` also builds the `ob` that the replay uses. The replay exits 2 if
that `ob` lacks the trial, and `--strict` makes a known gap that has reopened a
failure. If Cargo configuration sets a target directory or triple, pass the
path of that `ob` instead.

If the patch does not apply, `src/main.rs` has moved on from the base; use a
checkout of `eb943e7` with this directory copied in.

## What is exercised

- One unchanged executable serves the toolkit's `validate` and an unrelated
  notes application, and picks up an operation added to the OBI after the build.
- Changing only the implementation ID swaps between two word counters that give
  the same answers. Command help names the operation and the implementation.
- Undeclared, unpermitted, repeated, contradictory and malformed selections are
  refused whole, help included, before any implementation is entered.
- Help reads no command input and enters no implementation.
- The test process compiles in `app.rs` and gets the same rows and answers
  without the terminal edge. It is the only embedding tried.
- The replay adds size limits, interrupts, closed output, terminal output, and
  decoy files, programs and environment variables.

## Limits

- **Precompiled implementations only.** A new application can only recombine the
  four above. It cannot bring code, start a program, use a delegate, or call a
  service through its OBI's sources and bindings.
- **The authority is trusted as given.** Its owner, permissions and origin are
  not checked, and nothing is signed. Implementations run in the `ob` process
  with all of its access; there is no sandbox.
- **Descriptions are not verified.** An authority can bind `countWords` to the
  line sorter. Help shows both sides, but `ob` cannot tell that they disagree.
  Inputs and answers are not checked against the OBI's schemas.
- **Selection files must be regular files.** `-`, directories, devices, FIFOs
  and a file that is also standard input are refused. Symbolic links are
  followed. The two files are read one after the other, not as a snapshot. The
  command's own input does not have these restrictions.
- **Names are restricted.** A file application cannot use the name of any `ob`
  command, including `validate` and `help`, so a later `ob` command could
  invalidate an authority that works today. A name also cannot be the OBI's key
  or alias for a different operation. An operation can be exposed only once.
- **Sizes are bounded.** An authority has at most 64 KiB and 64 rows, and a name
  at most 64 bytes. The text implementations take at most 1 MiB.
- **Cancellation is cooperative.** A call cancelled before it starts does not
  run. Once started, only the word counters look at the token, once per line;
  validation and sorting run to the end. An answer already reached is still
  given. The executable never cancels the token: an interrupt ends the process.
  There are no timeouts.
- **Only macOS and Linux are targeted.** Windows has not been tried.

### Validation is not at parity

For the documents tested, hosted `validate` is compared with plain `ob validate`
on exit status and standard output only. Known differences:

- Kind data is not checked. A conformant document gets a warning that says so,
  so standard error differs.
- It takes one local document. It has no URL input, JSON output or other
  `ob validate` options.
- Its result line is a copy of private code in `ob validate`, which can drift.

### Test tracing

In a trial build, `OB_HOST_TRIAL_CALLS=<new file>` records the ID of each
implementation entered, after the run. It exists so that tests can tell which
code ran. It is not an audit log: it covers one thread, an interrupted run
leaves none, and a file that already exists is not overwritten but fails the
run after its output was shown.

## Decisions deferred

- Whether `ob` should host applications at all, and with what command syntax.
- The authority's format, location, versioning and trust model.
- How implementations are supplied beyond those compiled in, and how isolated.
- Whether schemas are enforced on inputs and answers.
- Timeouts, cancellation from the terminal, streaming and concurrent calls.
- How reserved names evolve as `ob` gains commands.
- Whether the embedding becomes a crate, and with what stability.
- Whether hosted validation should match `ob validate`, kind data included.

Taking this further means a new design and review, not applying the overlay to
a release branch. An ordinary build of the patched source would also need
`ob_host_trial` declared to Cargo, or it warns of an unexpected `cfg`.
