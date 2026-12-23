# Runtime trial: inert 32-path follow-up (AC-14)

**Status:** guide for a local follow-up to checkpoint `4255c1d`, under the full release hold.
All 32 files have passed one offline run of the checks in section 2; section 3 gives the
results. G2 is still open, and so are both adoption decisions: this run settles neither of
them. This is not a feature, an API or proposed syntax. The source comments call this work the
PD-8 trial.

**The trial is inert.** The follow-up changes only `experiments/runtime-trial/`. Nothing in the
`ob` build reads that directory until someone applies it to a disposable checkout and also sets
a compiler flag.

| File | Contents |
| --- | --- |
| `hook.patch` | Unchanged. Edits to `Cargo.toml` (declares the `ob_runtime_trial` cfg) and `src/main.rs` (two gated modules and their dispatch), for base `809d6b4` |
| `overlay/` | 32 new files: the checkpoint's 28 paths and four more tests |
| `MANIFEST.txt` | The paths of those 32 files, relative to the `ob` root |

The patch changes no dependency and does not touch `Cargo.lock`.

## What the follow-up changes

| Added test | Subject | What it checks |
| --- | --- | --- |
| `tests/no_verdict.rs` | **G1** | Undecided values through `--groups-trial` |
| `tests/runtime_undecided.rs` | **G1** | Undecided values through `--runtime-trial` |
| `tests/location_comparison.rs` | **G2** | What each side reports about an input that fails |
| `tests/ordinary_names.rs` | Neither | `ob validate` is unchanged beside two groups and a refused claim to its name |

Three existing overlay files also need the G1 edits, or the G1 tests will fail:
`src/runtime_trial/host.rs`, `src/runtime_trial/mod.rs` and `src/groups_trial/invoke.rs`.
Apply all three together. The other 25 checkpoint files stay as they are.

### G1 and G2 are different

| | G1: the value is **undecided** | G2: the value **fails** |
| --- | --- | --- |
| Example | The schema refers to a document that was not supplied | A required member is missing |
| `ob validate` | Exits 4 and says there is no verdict | Exits 1 and gives the location and keyword |
| Trial at the checkpoint | Exits 2 and wrongly says the value does not satisfy its schema | Exits 2 with one sentence that is the same for every fault |
| Follow-up | Changes the message to say it could not be decided. Still exits 2 and refuses the value | **Changes nothing.** The test records the difference |
| What a pass means | The trial no longer reports undecided as failing | The recorded difference is still there. **It is not parity** |

## 1. Prepare a disposable checkout

Never apply the trial to a working checkout. Set these four values: three absolute
paths and a commit ID.

- `REPO` is the root of the `ob` repository.
- `COMMIT` is the ID of a local commit that contains the 32-path overlay, the matching manifest
  and the three G1 edits. This guide names none, because the recorded run gives no commit ID.
  `4255c1d` is the 28-path checkpoint, and the block below refuses it. Do not use a branch name
  or `HEAD`, because those move.
- `WORKSPACE` is the directory that contains `tools/scratch_build.py`.
- `WORK` must not exist yet. Put it in your workspace's scratch area.

```sh
export REPO=/abs/path/to/ob
export COMMIT=the-follow-up-commit
export WORKSPACE=/abs/path/to/workspace
export WORK="$WORKSPACE/scratch/new-directory"
```

This block unpacks the commit, then applies only the patch and the overlay. You can paste it
into an interactive zsh. Continue only if it prints `prepared`.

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

# This must be the follow-up: 32 paths, and the G1 edit in all three files.
paths=$(grep -c . "$trial/MANIFEST.txt")
test "$paths" -eq 32 || { echo "not the follow-up: $paths manifest paths"; exit 1; }
for file in runtime_trial/host.rs runtime_trial/mod.rs groups_trial/invoke.rs; do
  grep -q InputUndecided "$trial/overlay/src/$file" || { echo "no G1 edit: $file"; exit 1; }
done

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

The last check also compares order. In the manifest, `tests/location_comparison.rs` follows
`tests/groups_validate.rs`; `tests/no_verdict.rs` and then `tests/ordinary_names.rs` follow
`tests/named_validation.rs`; and `tests/runtime_undecided.rs` follows `tests/project_api.rs`.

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
    # The follow-up: G1, G1, G2, and ordinary validation beside groups.
    cargo test --offline --locked --test no_verdict --test runtime_undecided \
      --test location_comparison --test ordinary_names --no-fail-fast || failed=1
    python3 -I -B compare_modes.py "$CARGO_TARGET_DIR/debug/ordinary/ob" \
      "$CARGO_TARGET_DIR/debug/enabled/ob" "$WORK/modes" || failed=1
  fi
  cargo clippy --offline --locked --bin ob --test experimental_surface --test same_sdk \
    --test groups_trial --test named_validation --test groups_validate \
    --test project_api --test toolkit_recovery --test pair_installed \
    --test no_verdict --test runtime_undecided --test location_comparison \
    --test ordinary_names -- -D warnings || failed=1
done
exit "$failed"
EOF
```

If your workspace has an environment setup file, source it from `$WORKSPACE` before you
paste the next block. Set `CARGO_HOME` only if the locked dependencies are in another
existing cache.

Set the environment **before** the wrapper, then run the script in the foreground. This one
wrapper run covers both builds and the four added tests; do not start another beside it.

```sh
cd "$WORKSPACE"
export CARGO_NET_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=2
export OB_CONFIG_DIR="$WORK/config"
python3 tools/scratch_build.py -- /bin/bash "$WORK/check.sh" > "$WORK/checks.log" 2>&1
echo "exit $?"
```

**Do not widen the selection.** A bare `cargo test` also runs `ob`'s other suites.

## 3. Check the counts, not just exit 0

A filter that matches nothing still passes. So does an added test built without the flag, which
has 0 tests.

### Recorded: the 28-path checkpoint

`id143.log` records these counts. It prints the full ID of `4255c1d` and builds in a directory
named `from4255c1d`. Every test and comparison counted here passed. Totals such as "of 12" add
the passed and filtered-out tests.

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

The log does not record its commands or an overall exit status, and does not show that
`cargo fmt` ran. The 5 skipped tests were read from the source, not the log.

### Recorded: the 32-path follow-up

`replay156.log` records one run of all 32 files, including the G1 edits. **Every selected test
passed: 26 in the ordinary build and 74 in the enabled build.** Expect the same counts when you
repeat it. Every row above has the same count in this run, including all 23 comparisons, and the
enabled build adds these 8 tests:

| Added check | Ordinary | Enabled | Subject | Before the G1 edits |
| --- | --- | --- | --- | --- |
| `no_verdict` | - | 3 | **G1** | An earlier version in `gap138.log`: 2 passed, 1 failed, with 4 of 6 comparisons mismatched |
| `runtime_undecided` | - | 1 | **G1** | No run is recorded |
| `location_comparison` | - | 3 | **G2** | 3 passed in `gap138.log` |
| `ordinary_names` | - | 1 | Neither | 1 passed in `id143.log`, added after its main run |

The other checks, and how each is known:

- **Formatting passed.** `cargo fmt` prints nothing when it passes. The log goes on to
  `CHECKING ordinary`, which section 2's script reaches only after that check succeeds.
- **Clippy finished in both builds** with no warning or error in the log. Section 2's script
  runs it with `-D warnings`.
- **The wrapper exited 0.** This was reported with the run; the log does not print it.
  `replay156.sh` returns a failure if the checks or the supplemental comparison below fail.

The log lists a SHA-256 hash for each of the 32 files, the manifest and the patch. Compare your
copies with that list before relying on these results. Its hash for this README is of an earlier
text.

`trial149.log` is an earlier, partial run with the G1 edits. Its 49 tests passed, including the
8 added ones, but it covers only the enabled build and omits `groups_trial`,
`commands::tests::` and the 23 comparisons.

### Supplemental: ordinary `ob invoke`

`ordinary_invoke_comparison` is **not part of the overlay, the manifest, section 2's script or
the counts above**. `replay156.sh` copied it in from elsewhere after the main checks had
finished, then ran it with the flag on. Its 1 test passed, and its own clippy run finished.

It records a difference, not parity. For `countWords.cli`, whose kind is `ob.trial.cli@1`,
ordinary `ob invoke` exits 2 with `ERR_BINDING_NOT_FOUND`, while the opt-in trial command exits
0 and prints `{"words":2}`. Section 2 does not reproduce this result.

### Read the results separately

- **G1 needs all 4 tests in `no_verdict` and `runtime_undecided`.** The `intended_parity_...`
  test alone would also pass if the trial wrongly accepted undecided values. The
  `historical_...` test rules that out; despite its name, it asserts the behavior after the fix.
- **G2 is still open, and a pass does not fix it.** A `location_comparison` failure
  means that something changed on one side, or that a valid input is no longer accepted. It says
  nothing about G1.
- **The 23 comparisons cover neither gap.** They compare ordinary commands and the trial's
  markers in the two builds.

Run as an ordinary user. As root, the test of recovery from an unreadable state directory
passes without showing anything.

## 4. Record and roll back

Keep `COMMIT`, `rustc -V`, `check.sh` and `checks.log`. If the wrapper reports that it kept
any output, record that path too. The two binaries belong to the temporary target; rerun
the script to rebuild them.

**To roll back, delete `$WORK`** once you have saved what you need. `REPO` was only read.

If the trial was ever applied elsewhere, reverse `hook.patch` and delete the paths in the
manifest **of the commit that was applied**: 32 for the follow-up, 28 for `4255c1d`. The older
manifest would leave the four added tests behind. Do this only if the collision check passed
before the trial was applied. Otherwise the overlay may have replaced a file that deletion will
not bring back.

To return to the checkpoint's behavior, prepare a new `WORK` from `4255c1d` with that commit's
own guide. Do not remove the four tests from a prepared checkout: the G1 edits would remain.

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

The four added tests all run the built `ob`. None of them runs a graph.

## Caveats when using an enabled build

- **There are two opt-ins.** The build needs `--cfg ob_runtime_trial`, and each run needs
  `--groups-trial`, `--groups-trial-export` or `--runtime-trial` as its first argument.
  These markers are a test harness.
- **An undecided value is still refused with exit 2.** From the source, the G1 edits change only
  the message. It gives no reason, and `ob validate` exits 4.
- **An undecided output is refused after the native has run.** Its answer is withheld, but the
  call has already happened.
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

- **The follow-up has one complete run, tied to no commit.** `replay156.log` identifies its
  files by hash only. It does not show section 1's preparation, and the `check.sh` it ran is not
  kept with it. The log's order and test counts match section 2's script.
- **G1 coverage is partial.** `no_verdict` covers an unavailable reference and an invalid
  pattern. `runtime_undecided` covers only the reference. No added test isolates a schema that
  cannot be prepared, which the source also reports as undecided.
- **G2 coverage is narrow.** It has three faults, one per input, on one line of ASCII, on the
  input side only.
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
- **Some comments cite files outside this set:** `REVIEW.md`, `ACTORS.md`, `AC14-MAP.md`,
  `api_vs_app.rs`, `pair_ordinary.rs` and `second_pair.rs`. No check above needs them.
- **The run records are not part of the overlay.** `id143.log`, `gap138.log`, `trial149.log`,
  `replay156.log` and `replay156.sh` are kept separately. A pass supports only the behavior
  listed above.
