# Runtime trial: inert local checkpoint (AC-14)

**Status:** a proposed local development checkpoint under the full release hold. It is not
a feature, an API or proposed syntax. The source comments call this work the PD-8 trial.

**This directory is inert.** A commit that preserves it adds only
`experiments/runtime-trial/`. Nothing in the `ob` build reads it until someone applies it
to a disposable checkout and also sets a compiler flag.

| File | Contents |
| --- | --- |
| `hook.patch` | Edits to `Cargo.toml` (declares the `ob_runtime_trial` cfg) and `src/main.rs` (two gated modules and their dispatch), for base `809d6b4` |
| `overlay/` | 28 new files: the trial source, its tests and fixtures, and `compare_modes.py` |
| `MANIFEST.txt` | The paths of those 28 files, relative to the `ob` root |

The patch changes no dependency and does not touch `Cargo.lock`.

## 1. Prepare a disposable checkout

Never apply the trial to a working checkout. Set these four values, all paths absolute.
`WORK` must not exist yet. Put it in your workspace's scratch area.

```sh
export REPO=/abs/path/to/ob              # root of the ob repository
export COMMIT=the-preserved-commit
export WORKSPACE=/abs/path/to/workspace  # contains tools/scratch_build.py
export WORK="$WORKSPACE/scratch/new-directory"
```

This block unpacks the commit, then applies only the patch and the overlay. Continue only
if it prints `prepared`.

```sh
bash -eu <<'EOF'
# Apart from this directory, the commit must be the base.
outside=$(git -C "$REPO" diff --name-only 809d6b4 "$COMMIT" -- . ':(exclude)experiments/runtime-trial')
test -z "$outside" || { echo "not the base: $outside"; exit 1; }

mkdir "$WORK" "$WORK/ob" "$WORK/config" "$WORK/modes"
git -C "$REPO" archive -o "$WORK/base.tar" "$COMMIT"
tar -xf "$WORK/base.tar" -C "$WORK/ob"
cd "$WORK/ob"
git init -q .      # throwaway index, never committed
git add -Af .

trial=experiments/runtime-trial
while IFS= read -r file; do
  if [ -e "$file" ] || [ -L "$file" ]; then echo "collision: $file"; exit 1; fi
done < "$trial/MANIFEST.txt"

git apply --check "$trial/hook.patch"
git apply "$trial/hook.patch"
git apply -R --check "$trial/hook.patch"
cp -R "$trial/overlay/." .

# Exactly two files changed, and exactly the manifest was added.
test "$(git diff --name-only)" = "$(printf 'Cargo.toml\nsrc/main.rs')"
git ls-files --others | diff - "$trial/MANIFEST.txt"
echo prepared
EOF
```

Keep the `git init`. Without it, `git apply` inside another repository can skip every path
and still succeed.

## 2. Run the checks offline

You need Rust 1.99.0 with `rustfmt` and `clippy` (`rust-toolchain.toml`), Python 3, and
every locked dependency, all already installed or cached. Read your workspace's
scratch-build rules first.

Save the checks as one script. Both builds share the target directory that the wrapper
selects, so the script copies the ordinary `ob` before it turns the flag on. Do not set
`CARGO_TARGET_DIR` or pass `--target-dir`.

```sh
cat > "$WORK/check.sh" <<'EOF'
set -eu
: "${CARGO_TARGET_DIR:?run this under the scratch wrapper}"
test -z "${CARGO_ENCODED_RUSTFLAGS:-}"    # it would override RUSTFLAGS
cd "$WORK/ob"
cargo fmt --all -- --check
failed=0
for mode in ordinary enabled; do
  echo "CHECKING $mode"
  if [ "$mode" = enabled ]; then
    export RUSTFLAGS="${RUSTFLAGS:-} --cfg ob_runtime_trial"
  fi
  cargo test --offline --locked --test experimental_surface --test same_sdk \
    --no-fail-fast || failed=1
  cargo test --offline --locked --bin ob -- commands::tests:: \
    --skip help_describes_renewal --skip merged_service --skip round_four_service \
    --skip the_context_pages --skip merged_safety || failed=1
  mkdir "$CARGO_TARGET_DIR/debug/$mode"
  cp "$CARGO_TARGET_DIR/debug/ob" "$CARGO_TARGET_DIR/debug/$mode/ob"
  if [ "$mode" = enabled ]; then
    cargo test --offline --locked --test groups_trial -- \
      one_build_serves_equal_groups_that_share_an_operation_key \
      a_refused_refresh_leaves_the_revision_that_was_active \
      removing_a_group_leaves_the_others_and_the_runtime \
      the_runtime_recovers_the_toolkit \
      without_the_marker_first_ob_is_what_it_was || failed=1
    cargo test --offline --locked --test named_validation -- \
      every_conclusion_is_an_answer_of_both_trials_and_a_status_of_ob_validate \
      a_document_that_is_not_there_fails_all_three \
      bytes_that_are_no_text_are_judged_by_ob_validate_alone \
      the_trials_count_the_raw_report_and_ob_validate_shows_it_grouped || failed=1
    cargo test --offline --locked --test groups_validate -- \
      every_conclusion_is_a_completed_answer \
      an_invalid_document_is_judged_from_standard_input_and_from_json \
      an_input_that_cannot_be_given_is_not_judged \
      it_is_listed_beside_words_and_each_reaches_its_own_native \
      the_application_copy_does_not_have_it || failed=1
    cargo test --offline --locked --test project_api --test toolkit_recovery \
      --test pair_installed --no-fail-fast || failed=1
    python3 -I -B compare_modes.py "$CARGO_TARGET_DIR/debug/ordinary/ob" \
      "$CARGO_TARGET_DIR/debug/enabled/ob" "$WORK/modes" || failed=1
  fi
  cargo clippy --offline --locked --bin ob --test experimental_surface --test same_sdk \
    --test groups_trial --test named_validation --test groups_validate \
    --test project_api --test toolkit_recovery --test pair_installed \
    -- -D warnings || failed=1
done
exit "$failed"
EOF
```

Set the environment **before** the wrapper, then run the script in the foreground:

```sh
cd "$WORKSPACE"
# Source the workspace's environment setup here, if it has one. Set CARGO_HOME only if
# the locked dependencies are in another existing cache.
export CARGO_NET_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=2
export OB_CONFIG_DIR="$WORK/config"
python3 tools/scratch_build.py -- /bin/bash "$WORK/check.sh" > "$WORK/checks.log" 2>&1
echo "exit $?"
```

**Do not widen the selection.** A bare `cargo test` also runs `ob`'s other suites.

**Check the counts, not just exit 0.** A filter that matches nothing still passes. These
counts were read from the source on Unix. They are not recorded results.

| Check | Ordinary | Enabled | What it covers |
| --- | --- | --- | --- |
| `experimental_surface` | 4 | 4 | The trial is absent from an ordinary build |
| `same_sdk` | 3 | 4 | One publisher OBI through three callers, `ob` only when enabled |
| `commands::tests::` | 19 | 19 | `ob`'s ordinary command and help pages; 5 more are skipped |
| `groups_trial` | - | 6 of 12 | Equal groups, refused refresh, removal, recovery |
| `named_validation` | - | 4 of 5 | `ob validate` beside both trial routes |
| `groups_validate` | - | 5 of 6 | The toolkit's `validate` command |
| `project_api` | - | 9 | Command names derived from an interface's operation keys |
| `toolkit_recovery` | - | 12 | Exported toolkit texts |
| `pair_installed` | - | 3 | Two stored graph documents, one refreshed and one removed |
| `compare_modes.py` | - | 23 checks | Ordinary commands match in both builds |

Run as an ordinary user. As root, the test of recovery from an unreadable state directory
passes without showing anything.

## 3. Record and roll back

Keep `COMMIT`, `rustc -V`, `check.sh` and `checks.log`. If the wrapper reports that it kept
any output, record that path too. The two binaries belong to the temporary target; rerun
the script to rebuild them.

**To roll back, delete `$WORK`** once you have saved what you need. `REPO` was only read.
If the trial was ever applied elsewhere, reverse `hook.patch` and delete the 28 manifest
paths, but only if the collision check passed before it was applied. Otherwise the overlay
may have replaced a file that deletion will not bring back.

## Two different things are tested

**The publisher path runs in the built `ob`.** In `same_sdk`, a synthetic publisher's OBI
is registered with separate grants. `ob` follows its `ob.trial.cli@1` bindings to text
natives compiled into `ob`. The same OBI is also called in the test process, through
`Route::call` and through a hand-wired SDK invoker. All three are expected to give the
same answers when the input meets its schema. When it does not, the hand-wired caller
still answers, while the other two refuse.

**The graph runs only in the test process.** In `pair_installed`, `ob` stores, refreshes,
copies and removes the documents. The runner in `tests/pair_graph/` and the in-memory
suppliers in `tests/pair_ordinary/` are test code. When `ob` itself calls one of these
commands, the test expects exit 2 with `ERR_BINDING_NOT_FOUND`. A graph answer here is
never evidence that `ob` ran a graph.

## Caveats when using an enabled build

- **There are two opt-ins.** The build needs `--cfg ob_runtime_trial`, and each run needs
  `--groups-trial`, `--groups-trial-export` or `--runtime-trial` as its first argument.
  These markers are a test harness.
- **Recovery restores no registration.** `runtime recover <new-state>` writes only this
  build's two toolkit texts, to a path that must not exist.
- **Recovery is not atomic.** If a write fails partway, it leaves an incomplete directory,
  and a retry to that path is refused with `already exists`. Existing state is untouched.
  Use another new path, or inspect the incomplete directory and delete it first.
- **Refresh and removal have no undo.** Save the output of
  `ob --groups-trial <state> --copy <group>` first. A damaged registration cannot be copied
  that way, so copy its `<state>/<group>.group.json` file instead.
- **Groups without bindings skip schema checks.** `ob` then runs the granted native
  directly.
- **One binding affects the whole group.** Once a registered OBI has any binding, an
  exposed command without its own binding fails. It does not fall back to its native.
- **Few natives.** A registered group can be granted only `text.count-words`,
  `text.count-lines` or `text.sort-lines`. No binding can reach `text.count-lines`.
- **`toolkit validate` is not `ob validate`.** It exits 0 for any conclusion, so its exit
  status does not say whether the document conforms.

## Gaps

- **Some trial tests are not selected:** the 7 unit tests in `groups_trial::tests`, 6 in
  `groups_trial` (including the one for a damaged registration), and 1 each in
  `named_validation` and `groups_validate`. Clippy compiles all but the unit tests without
  running them.
- **No test covers a recovery that fails partway.** That caveat was read from the source.
- **The HTTP comparison is missing.** No file here serves or calls these operations over
  HTTP, so nothing compares an HTTP host with `ob` or the in-process callers.
  `generated.obi.json` came from OpenAPI, but the tests only read it as data.
- **No independent party.** The publisher OBIs are synthetic, and the hand-wired caller
  is test code that shares its natives with `Route::call`.
- **The core text is not included.** Documents declare OpenBindings `0.2.0` and are judged
  by the SDK revision pinned in `Cargo.toml`. Nothing here was checked against the core.
- **Some comments cite files outside this set:** `REVIEW.md`, `ACTORS.md`,
  `api_vs_app.rs`, `pair_ordinary.rs` and `second_pair.rs`. No check above needs them.
- **No results are recorded here.** A pass supports only the behavior listed above.
