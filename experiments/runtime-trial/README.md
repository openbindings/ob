# Runtime trial: inert 33-path follow-up (AC-14)

**Status:** guide for a local, inert checkpoint of the 33-path overlay, under the full release hold.
**One complete run of the 33 files is recorded, and it passed:** 26 tests in the ordinary build,
77 in the enabled build, 23 comparisons and strict lint. It checked an uncommitted candidate, so
the check of the commit itself is a separate step (section 1). G2 is still open, and so are both
adoption decisions: nothing here settles any of them. This is not a feature, an API or proposed
syntax. The source comments call this work the PD-8 trial.

**The trial is inert.** The follow-up changes only `experiments/runtime-trial/`. Nothing in the
`ob` build reads that directory until someone applies it to a disposable checkout and also sets
a compiler flag.

| File | Contents |
| --- | --- |
| `hook.patch` | Unchanged. Edits to `Cargo.toml` (declares the `ob_runtime_trial` cfg) and `src/main.rs` (two gated modules and their dispatch), for base `809d6b4` |
| `overlay/` | 33 new files: the 32 earlier paths, three of them edited, and one more test |
| `MANIFEST.txt` | The paths of those 33 files, relative to the `ob` root |

The patch changes no dependency and does not touch `Cargo.lock`.

## What the follow-up changes

Exactly four overlay files differ from the 32-path overlay. The other 29 stay as they are.

| File | Change |
| --- | --- |
| `src/groups_trial/invoke.rs` | Can add the path and keyword of a failing JSON input, only when asked |
| `tests/trial_locations.rs` | **New.** 3 tests of that detail, on and off |
| `tests/location_comparison.rs` | Clears the variable for each `ob` it runs. Its expectations are the same |
| `tests/same_sdk.rs` | Clears the variable for each `ob` it runs. Its expectations are the same |

The manifest gains one line, `tests/trial_locations.rs`, at the end. The G1 edits in
`src/runtime_trial/host.rs`, `src/runtime_trial/mod.rs` and `src/groups_trial/invoke.rs` are
already in the 32-path overlay and must stay.

### G1 and G2 are different

| | G1: the value is **undecided** | G2: the value **fails** |
| --- | --- | --- |
| Example | The schema refers to a document that was not supplied | A required member is missing |
| `ob validate` | Exits 4 and says there is no verdict | Exits 1 and gives the location and keyword |
| Trial at `4255c1d` | Exits 2 and wrongly says the value does not satisfy its schema | Exits 2 with one sentence that is the same for every fault |
| Trial at 32 paths | Says it could not be decided. Still exits 2 and refuses the value | The same as at `4255c1d` |
| Trial at 33 paths, by default | The same as at 32 paths | **The same as at 32 paths** |
| Trial at 33 paths, with detail on | The same as at 32 paths | Adds the path and keyword under the same sentence. Still exits 2 |

The detail is trial instrumentation. **It is not parity with `ob validate`, and it does not
close G2.**

### Optional path and keyword detail

The detail is off unless **all** of these hold:

- the build has `--cfg ob_runtime_trial`;
- the run starts with `--groups-trial` and has `--json-input`;
- the command is called through a binding; and
- `OB_GROUPS_TRIAL_INPUT_DETAIL` is exactly `1`. Any other value leaves it off.

An input that fails its schema then gets one indented line for each reported problem. From the
source, `{"text":5}` where `text` must be a string gives:

```text
error: mine words was not called: the input does not satisfy its schema
  at /text: type
```

The exit status, the empty standard output and the trace are the same as without it. No native is
entered. Without the variable, the trial writes what it wrote at 32 paths.

Its limits, read from the source unless a test is named:

- **Failing JSON inputs only.** Text input, undecided values, output failures and
  `--runtime-trial` get no detail.
- **Path and keyword only.** There is no line, column, offset or message. Those messages can
  repeat input values, so they are left out. A path still shows member names from the input.
- **A missing member is not named.** `{}` gives `at /: required`.
- **The root is shown as `/`.** `ob validate -F json` gives `""`. A member named `""` also has
  the path `/`, so the two look alike.
- **The keyword is not always the JSON `code`.** Under some `false` schemas, such as
  `"items": false`, the keyword is `items` where the code is `falseSchema`.
- **`anyOf` and `oneOf` can mislead.** Only one alternative's problems are listed, without
  saying so.
- **Long lists are cut.** Up to 11 problems are all shown; beyond that, 10 and a count. The
  length of a line has no limit.
- **It comes from a second check.** The refusal uses the SDK's `evaluate` and the detail uses
  `explain`. If the second does not also report a failure, or lists no problems, only the general
  sentence appears. The refusal stands either way.

## 1. Prepare a disposable checkout

Never apply the trial to a working checkout. Set these four values: three absolute
paths and a commit ID.

- `REPO` is the root of the `ob` repository.
- `COMMIT` is the ID of a local commit that contains the 33-path overlay and the matching
  manifest. This guide names none, because the recorded run used an uncommitted candidate. The
  block below refuses the 28-path checkpoint `4255c1d` and any 32-path commit. Do not use a
  branch name or `HEAD`, because those move.
- `WORKSPACE` is the directory that contains `tools/scratch_build.py`.
- `WORK` must not exist yet. Put it in your workspace's scratch area.

```sh
export REPO=/abs/path/to/ob
export COMMIT=the-33-path-commit
export WORKSPACE=/abs/path/to/workspace
export WORK="$WORKSPACE/scratch/new-directory"
```

This block unpacks the commit, then applies only the patch and the overlay. You can paste it
into an interactive zsh. Continue only if it prints `prepared 33 paths`.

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

# This must be the 33-path follow-up, not the 32-path overlay or the 28-path checkpoint.
paths=$(grep -c . "$trial/MANIFEST.txt")
test "$paths" -eq 33 || { echo "not the 33-path follow-up: $paths manifest paths"; exit 1; }
# The G1 edit, in three files.
for file in runtime_trial/host.rs runtime_trial/mod.rs groups_trial/invoke.rs; do
  grep -q InputUndecided "$trial/overlay/src/$file" || { echo "no G1 edit: $file"; exit 1; }
done
# The location change, in four files.
for file in src/groups_trial/invoke.rs tests/same_sdk.rs tests/location_comparison.rs \
  tests/trial_locations.rs; do
  grep -q OB_GROUPS_TRIAL_INPUT_DETAIL "$trial/overlay/$file" ||
    { echo "no location change: $file"; exit 1; }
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
echo "prepared $paths paths"
EOF
```

Keep the `git init`. Without it, `git apply` inside another repository can skip every path
and still succeed.

**Recorded so far:** `apply180.sh` holds this block from `cd "$WORK/ob"` onward. It was run on an
archived copy of the uncommitted candidate, before the run in section 3. The lines above that
`cd` compare `COMMIT` with the base and unpack it. They need a commit, so they have not been run
for the 33 paths. Run the whole block once the commit exists.

The last check also compares order. In the manifest, `tests/trial_locations.rs` is the last
line, after `tests/toolkit_recovery.rs`. The other 32 lines keep their order.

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
unset OB_GROUPS_TRIAL_INPUT_DETAIL        # trial_locations sets it for its own runs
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
    # From the 32-path overlay: G1, G1, G2, and ordinary validation beside groups.
    cargo test --offline --locked --test no_verdict --test runtime_undecided \
      --test location_comparison --test ordinary_names --no-fail-fast || failed=1
    # The 33rd path: the optional G2 detail. Without the flag this file has 0 tests.
    listed=$(cargo test --offline --locked --test trial_locations -- --list |
      grep -c ': test$') || true
    test "$listed" -eq 3 || { echo "trial_locations has $listed tests, not 3"; failed=1; }
    cargo test --offline --locked --test trial_locations || failed=1
    python3 -I -B compare_modes.py "$CARGO_TARGET_DIR/debug/ordinary/ob" \
      "$CARGO_TARGET_DIR/debug/enabled/ob" "$WORK/modes" || failed=1
  fi
  cargo clippy --offline --locked --bin ob --test experimental_surface --test same_sdk \
    --test groups_trial --test named_validation --test groups_validate \
    --test project_api --test toolkit_recovery --test pair_installed \
    --test no_verdict --test runtime_undecided --test location_comparison \
    --test ordinary_names --test trial_locations -- -D warnings || failed=1
done
exit "$failed"
EOF
```

If your workspace has an environment setup file, source it from `$WORKSPACE` before you
paste the next block. Set `CARGO_HOME` only if the locked dependencies are in another
existing cache.

Set the environment **before** the wrapper, then run the script in the foreground. This one
wrapper run covers both builds and every test named here; do not start another beside it.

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
has 0 tests. The script checks this only for `trial_locations`; check the other counts yourself.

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

### Recorded: the 32-path overlay

`replay156.log` records one run of all 32 files, including the G1 edits, **before the location
change**. Every selected test passed: 26 in the ordinary build and 74 in the enabled build. Every
row above has the same count in this run, including all 23 comparisons, and the enabled build adds
these 8 tests:

| Added check | Ordinary | Enabled | Subject | Before the G1 edits |
| --- | --- | --- | --- | --- |
| `no_verdict` | - | 3 | **G1** | An earlier version in `gap138.log`: 2 passed, 1 failed, with 4 of 6 comparisons mismatched |
| `runtime_undecided` | - | 1 | **G1** | No run is recorded |
| `location_comparison` | - | 3 | **G2** | 3 passed in `gap138.log` |
| `ordinary_names` | - | 1 | Neither | 1 passed in `id143.log`, added after its main run |

The other checks, and how each is known:

- **Formatting passed.** `cargo fmt` prints nothing when it passes. The log goes on to
  `CHECKING ordinary`, which the script reaches only after that check succeeds.
- **Clippy finished in both builds** with no warning or error in the log. The script runs it
  with `-D warnings`.
- **The wrapper exited 0.** This was reported with the run; the log does not print it.
  `replay156.sh` returns a failure if the checks or the supplemental comparison below fail.

The log's hashes are for the 32-path files. For the current overlay, use those in `replay180.log`.

`trial149.log` is an earlier, partial run with the G1 edits. Its 49 tests passed, including the
8 added ones, but it covers only the enabled build and omits `groups_trial`,
`commands::tests::` and the 23 comparisons.

### Recorded: targeted runs of the location change

`locrun173.log` came before the complete run below. It lists hashes for the four changed files,
`no_verdict.rs` and `runtime_undecided.rs`; all six match `replay180.log`. It has two rounds of
tests of the overlay, and every test passed:

| Check | First round | Second round |
| --- | --- | --- |
| `location_comparison` | 3 | 3 |
| `same_sdk` | 4 | 4 |
| `trial_locations` | 3 | 3 |
| `no_verdict` | 3 | - |
| `runtime_undecided` | 1 | - |

A lint pass then finished with no warning. **This is not a complete run.** It has no ordinary
build, no 23 comparisons and none of the other suites. The log does not show its commands, how
the variable was set in either round, which targets were linted, or a formatting result.

`locrun165.log` is earlier. Its `trial_locations.rs` has a different hash and a formatting
difference, so use `locrun173.log` instead.

### Recorded: the complete run of the 33-path follow-up

`replay180.log` records one run of all 33 files, **including the location change**. Expect the
same counts from section 2:

- **Tests:** 26 passed in the ordinary build and 77 in the enabled build. The 77 are the 74 of
  the 32-path run, with the same count for each check, and the 3 `trial_locations` tests below.
- **Comparisons:** 23 of 23 held.
- **Formatting and lint:** the log reaches `CHECKING ordinary`, which follows the formatting
  check. Clippy then finished in both builds with no warning or error.
- **Exit status:** the wrapper exited 0. This was reported with the run; the log does not print
  it. `replay180.sh` returns a failure if `check.sh` or the supplemental `host_values` checks fail.

The log lists a SHA-256 hash for each of the 33 files, the manifest, the patch, `Cargo.lock` and
the two patched files. Its hash for this guide is from before the results were written here.

These were unoptimized builds on one machine. The run is not evidence about HTTP or production
use, and it tests no line, column or offset for the trial, because the trial reports none.

| `trial_locations` test | What it checks |
| --- | --- |
| `a_fault_in_an_array_item_is_located` | `/request/parts/1/label` and `minLength` are named with detail on; only the general sentence appears with it off |
| `a_fault_in_a_nested_object_is_located` | The same for `/request/options/tags` and `uniqueItems` |
| `a_valid_nested_input_is_answered` | A valid input is still answered with detail on |

### Supplemental: ordinary `ob invoke`

`ordinary_invoke_comparison` is **not part of the overlay, the manifest, section 2's script or
the counts above**. `replay156.sh` copied it in from elsewhere after the main checks had
finished, then ran it with the flag on. Its 1 test passed, and its own clippy run finished.

It records a difference, not parity. For `countWords.cli`, whose kind is `ob.trial.cli@1`,
ordinary `ob invoke` exits 2 with `ERR_BINDING_NOT_FOUND`, while the opt-in trial command exits
0 and prints `{"words":2}`. That was before the location change. `replay180.sh` did not repeat it,
and section 2 does not reproduce it.

### Separate: `host_values`

`host_values` is **not part of this follow-up**: not the overlay, the manifest, section 2's
script or any count above. `replay180.sh` copied it in after the overlay checks had finished and
ran it with the flag on. Its 5 tests passed, and its own clippy run finished with no warning. The
log does not record the file's hash.

An earlier run, in `locrun173.log`, also passed the 5 tests but failed clippy on
`cloned_ref_to_slice_refs`. The `replay180.log` result replaces it.

`HOST-EVIDENCE.md` is a separate read-only review of the file, written before that rerun. It found
no caller that uses HTTP and no independent host. Neither run says anything about the location
change. Do not copy the file into this overlay: preparation would refuse the extra path.

### Read the results separately

- **G1 needs all 4 tests in `no_verdict` and `runtime_undecided`.** The `intended_parity_...`
  test alone would also pass if the trial wrongly accepted undecided values. The
  `historical_...` test rules that out; despite its name, it asserts the behavior after the fix.
- **G2 is still open, and a pass does not fix it.** `location_comparison` pins the default: the
  same sentence for every fault. Where its comments call a fact `omitted`, that is the default,
  not the run with detail on. A failure means that something changed on one side, or that a valid
  input is no longer accepted. It says nothing about G1.
- **`trial_locations` covers only the optional detail.** A pass shows that two nested faults are
  located on request and that the default is unchanged for them.
- **The 23 comparisons cover neither gap and not the detail.** They compare ordinary commands and
  the trial's markers in the two builds, with the variable unset.

Run as an ordinary user. As root, the test of recovery from an unreadable state directory
passes without showing anything.

## 4. Record and roll back

Keep `COMMIT`, `rustc -V`, `check.sh` and `checks.log`, with a SHA-256 hash of each of the 33
files, the manifest and the patch. If the wrapper reports that it kept any output, record that
path too. The two binaries belong to the temporary target; rerun the script to rebuild them.

**To roll back, delete `$WORK`** once you have saved what you need. `REPO` was only read.

If the trial was ever applied elsewhere, reverse `hook.patch` and delete the paths in the
manifest **of the commit that was applied**: 33 for this follow-up, 32 for the overlay before it,
28 for `4255c1d`. An older manifest would leave added tests behind. Do this only if the collision
check passed before the trial was applied. Otherwise the overlay may have replaced a file that
deletion will not bring back.

To return to earlier behavior, prepare a new `WORK` from the earlier commit with that commit's
own guide. Do not just remove tests from a prepared checkout: the source edits would remain. To
turn only the detail off, leave the variable unset.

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

The four tests added at 32 paths and `trial_locations` all run the built `ob`. None of them runs
a graph.

## Caveats when using an enabled build

- **There are two opt-ins, and a third for detail.** The build needs `--cfg ob_runtime_trial`,
  and each run needs `--groups-trial`, `--groups-trial-export` or `--runtime-trial` as its first
  argument. These markers are a test harness. The location detail also needs its variable.
- **The variable is inherited.** If it is exported in a shell, every enabled `--json-input` call
  from that shell can print detail. Set it for one command at a time.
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

- **The 33-path run is tied to no commit.** `replay180.log` identifies its files by hash. The
  comparison of a commit with the base, and its unpacking, remain to be done (section 1).
- **Two parts of that run are not in its log.** The log does not show the output of
  `apply180.sh`, and the `check.sh` it ran is not kept with it. The log's order and test counts
  match section 2's script.
- **The 32-path run is tied to no commit.** `replay156.log` identifies its files by hash only. It
  does not show section 1's preparation, and the `check.sh` it ran is not kept with it. The log's
  order and test counts match the 32-path guide's script.
- **G1 coverage is partial.** `no_verdict` covers an unavailable reference and an invalid
  pattern. `runtime_undecided` covers only the reference. No added test isolates a schema that
  cannot be prepared, which the source also reports as undecided.
- **G2 coverage is narrow.** `location_comparison` has three faults, one per input, on one line
  of ASCII, on the input side only. `trial_locations` has two more, also one per input.
- **Most limits of the detail are untested:** several faults at once, a missing member, the root,
  `false` schemas, `anyOf` and `oneOf`, more than 11 problems, incomplete detail, and values of
  the variable other than `1`.
- **`trial_locations` is loose in two places.** With detail on, it accepts any nonzero exit
  status, provided the default run has the same one. It does not check that the general sentence is
  still there with detail on.
- **`evaluate` and `explain` were not compared in the SDK source,** which is not included here.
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
  `replay156.log`, `replay156.sh`, `locrun165.log`, `locrun173.log`, `apply180.sh`, `replay180.sh`,
  `replay180.log` and `HOST-EVIDENCE.md` are kept separately. A pass supports only the behavior
  listed above.
