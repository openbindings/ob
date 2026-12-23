# Runtime trial: inert 35-path overlay with wider tests of the input detail (AC-14)

**Status:** guide for a proposed local, inert candidate, under the full release hold. The candidate
adds two test files, `tests/trial_alternatives.rs` and `tests/trial_member_names.rs`, and updates
`tests/trial_locations.rs`. The paths go from 33 to 35.

**The 35-path overlay has one complete run, in `activate275.log`.** It passed 26 tests in the ordinary
build, 89 in the enabled build and 23 comparisons, with strict lint in both builds. The two group tests
in `src/groups_trial/mod.rs`, which cover the lifecycle of a registration and of a host, then passed
separately. Section 3 has the counts and limits.

**That run tested an archive plus this candidate, not a commit.** The archive is of commit
`d0a3fbd2720b3f328f3a7bcfbce5a5f96837978c`. Five files were then put on top: the three test files, the
manifest and this guide. `d0a3fbd` alone is not the tested tree, and no commit that contains the
candidate is recorded.

**Older records are of older files.** `pub240.log` is the complete run of the 33-path overlay before
this one, with 78 tests in the enabled build. `state214.log` is the complete run of the 33-path overlay before
the third-text test, with 77 tests in the enabled build. `post218.log` records the preparation of a commit with those
files and ran no tests. `pub233.log` is a partial run from before the new test was formatted.

G2 is still open, and so are both adoption decisions: nothing here settles any of them. This is
not a feature, an API or proposed syntax. The source comments call this work the PD-8 trial.

**The trial is inert.** The checkpoint changes only `experiments/runtime-trial/`. Nothing in the
`ob` build reads that directory until someone applies it to a disposable checkout and also sets
a compiler flag.

| File | Contents |
| --- | --- |
| `hook.patch` | Unchanged. Edits to `Cargo.toml` (declares the `ob_runtime_trial` cfg) and `src/main.rs` (two gated modules and their dispatch), for base `809d6b4` |
| `overlay/` | 35 new files: the 33 earlier paths, with `trial_locations.rs` updated, and two more test files |
| `MANIFEST.txt` | The paths of those 35 files, relative to the `ob` root |

The patch changes no dependency and does not touch `Cargo.lock`.

## What this candidate changes

Only tests change. All three files test the optional path and keyword detail described below:

| File in `overlay/tests/` | Change | Tests |
| --- | --- | --- |
| `trial_alternatives.rs` | **New.** Failures of `anyOf` and `oneOf`, and a whole value of the wrong type | 5 |
| `trial_locations.rs` | **Updated.** Adds several faults in one input and missing members, and is stricter | 6, was 3 |
| `trial_member_names.rs` | **New.** Faults under names with non-ASCII letters, `/` and `~` | 3 |

The manifest gains the two new paths. The patch, the other 32 files, the source of the trial and the
dependencies stay as they are.

`activate275.log` gives these SHA-256 hashes for the candidate's files, apart from this guide. **The
overlay and manifest must match them:**

| File | SHA-256 |
| --- | --- |
| `trial_alternatives.rs` | `b45d9ec99d3dc22f20fd7cfd8bdbd07ccf69c645a44cf5511a47e9c05ce2633c` |
| `trial_locations.rs`, formatted | `98d0928078087698e457d52bb0b4c77352951a145051ce328aa9e338f0acb30b` |
| `trial_member_names.rs` | `ea5a7815b678422af3a0ecca924983042d7acbdf99cc8ad9c039355d7c444374` |
| `MANIFEST.txt` | `ca65dcd4acf21ccdc564a67775986b0eccd28506343e87c4055731e658b0a9f8` |

**Two files of the earlier `detailrun270.log` must not be used:**

| File | SHA-256 | Why not |
| --- | --- | --- |
| `trial_locations.rs`, not formatted | `c85e60eb765e66c4e59c4dd39bf476e374725544a1c330f2b78dd4a3c918517f` | It fails `cargo fmt --check`, so `check.sh` stops before any test |
| `pair_installed.rs`, 7 tests | `c474d8f03653e36493b687cbba758028c2d2a4cb36881c4a808ab153e5d3e636` | The overlay keeps its own file, with 4 tests |

### What the 14 tests check

Each fault is given to `ob validate -F json` and to the trial, with the detail on and off:

- **`trial_locations`:** two faults in one input each get one line of their own, and a missing member
  is located at the object that lacks it. The general sentence must come first, and the exit status
  must be 2. With the variable unset, empty, `0` or `true`, only the general sentence appears.
- **`trial_alternatives`:** the trial gives the path and keyword that `ob validate` reports. Only
  `ob validate` says that they come from one of several alternatives, or which ones matched.
- **`trial_member_names`:** both give the same path for `straße` and for `in/out~`, which is written
  `in~1out~0`. Only `ob validate` gives a line, column and offset.

Each file also has a control whose valid input must be answered. **A pass does not close G2.** It
records what the detail says and what it leaves out.

## Earlier change: the third-text test

This change is already in the overlay that `pub240.log` covers. One overlay file was replaced:
`overlay/tests/pair_installed.rs`. It went from 3 tests to 4. Apart from the new test, only one import
and one sentence of the header comment changed. The manifest, the patch, the other 32 files and the
dependencies stayed as they were.

The new test is `an_installed_third_text_without_its_new_supplier_stops_before_any_call`:

- The built `ob` registers the pair, refreshes `mine` to the third text at revision 2, and copies it
  back. The third text's `counter` dependency needs the operation `countAll`.
- The test's own runner gets that copy with suppliers for `sortLines` and `countFirst` only.
- It must stop with `trial.unlinked`, naming the step `count` and the dependency `counter`. Both
  suppliers' records must be empty, so `countFirst` must not stand in for `countAll`.
- As a control, the same copy with a `countAll` supplier must answer 4.

**An empty record is not the same as never opening a call.** A supplier records a text only after it
has received an input. A call that was opened but delivered no input would also leave the record
empty. That no call was opened comes from the source of `tests/pair_graph/runner.rs`: it finds a link
for every step before its first call, and returns `trial.unlinked` only from that check. The test
does not count opened calls.

**What a pass does not show:** that `ob` runs graphs, how suppliers are reused across revisions, how
a supplier is refused because of its kind, or any rule of the core. `trial.unlinked` is the test
runner's own code.

These SHA-256 hashes tell the versions of the file apart. The current file must match the last row:

| Version | Tests | SHA-256 |
| --- | --- | --- |
| Before the third-text test (`state214.log`, `post218.log`) | 3 | `232b15920d6b07f57af88c70b3fae3dad81d1f3e29d172ea36d13a966442060b` |
| Before formatting (`pub233.log`) | 4 | `d846a37d32ca114175438e3b3d72935803144477b0df4c3295fb82803be3b96a` |
| Formatted, current (`pub240.log`, `activate275.log`) | 4 | `0e85a13e17bd66bad53209ecf6039068cfeb37c6997e0f1e77bf0d7a16502c2e` |

## Earlier change: the two group tests

This change is already in the overlay that `state214.log` covers. One overlay file was replaced:
`overlay/src/groups_trial/mod.rs`. In the targeted run, `statecheck207.log`, it was byte for
byte the same as the `src/groups_trial/mod.rs` that was tested: the script compares the two with
`cmp` and stops if they differ. The log gives the SHA-256 hash of the tested file. Compare your
overlay file with it:

```text
5513f440518bb8bb383d3dd7f049e6abc121d215cfb18aa09a2fa5c42673e2ea  src/groups_trial/mod.rs
```

| | Old `mod.rs` | Current `mod.rs` |
| --- | --- | --- |
| Lines | 1035 | 1381 |
| Unit tests in `groups_trial::tests` | 7 | 9: the same 7 and two new ones |
| Code outside the test module | - | Read the same as the old file when the two were compared |

The new lines are the two tests, their helpers and their imports. The manifest, the patch and the
dependencies stayed as they were: the crates that the tests use were already in `Cargo.toml`. At the
time of that change, the other source files of both modules and the 13 Rust files directly in
`tests/` had the same line counts in the overlay and the trial. That was not a byte comparison: only
`mod.rs` had one.

### What the two group tests are for

This section is complete without other notes. The intent and limits come from `STATE-REVIEW.md`, a
read-only review that found no blocker in either test. It compiled and ran nothing. It is older than
the targeted run and the current `mod.rs`, so its remarks that the overlay lacks the tests are
out of date.

**`a_stale_copy_does_not_replace_a_newer_revision`** covers the store on disk.

- Callers A and B copy `notes` at revision 1. B's refresh makes it revision 2.
- A's edit is valid but names revision 1. It must be refused for its revision, with every byte in
  the state directory unchanged.
- A then copies revision 2, and its refresh must make revision 3.
- At each accepted revision, the file, the copy, the answer, the long list and the catalogue must
  agree. The other group, `lists`, must stay as it was registered.

The existing `a_refused_refresh_leaves_the_revision_that_was_active` tries only a revision that is
too new, 2 against 1. An old revision against a newer one is new coverage.

**`a_live_host_adds_one_group_and_keeps_it_through_two_refusals`** covers one in-memory `Host`.

- The host first answers for its own `runtime` group. It is then given `toolkit`, and both answer.
- It must refuse a second `toolkit`, whose document has a different binding key, and a group
  `other`, whose third exposure names an operation that its document does not declare.
- After both refusals, the groups, the `toolkit` document and its command names must be as before,
  and `other` must have left nothing.
- `countWords` is called through the host's routes and by an SDK invoker wired by hand, which is
  given only the host's documents. Both must report the expected binding and answer.
- The host's own natives must have been entered exactly 5 times, all `count-words`: 1 + 2 + 2.

**What their pass does not show:**

- **Unchanged grants or exposures.** The refused `toolkit` passes the same ones as the original, so
  the test would miss a refusal that replaced them. The source inserts only after every check.
- **A working `validate`.** It is listed but never called.
- **Calls between the two refusals.** After the first, only the document and command names are
  checked.
- **A refreshed registration served by a `Host`.** The two tests use separate registries.
- **`ob` itself.** The store test skips argument parsing and the `registry.refresh` primitive, and
  its calls follow no binding. Neither test covers separate processes, exit codes or printed output.
- **Command entries in the catalogue.** Only the group's name and summary are checked.
- **Which primitive answers at revision 2.** `notes` and `lists` then use the same one and give the
  same answer. Only their texts, digests and revisions tell them apart.

## What the 33-path follow-up changed

This earlier change is also in `overlay/`, and `replay180.log` and `state214.log` cover it. It touched
exactly four overlay files. The newer `mod.rs` and `pair_installed.rs` above were the fifth and sixth
differences from the 32-path overlay. The other 27 files stayed as they were. The 35-path candidate
then updates `trial_locations.rs` and adds two files.

| File | Change |
| --- | --- |
| `src/groups_trial/invoke.rs` | Can add the path and keyword of a failing JSON input, only when asked |
| `tests/trial_locations.rs` | **New then.** 3 tests of that detail, on and off. It now has 6 |
| `tests/location_comparison.rs` | Clears the variable for each `ob` it runs. Its expectations are the same |
| `tests/same_sdk.rs` | Clears the variable for each `ob` it runs. Its expectations are the same |

The manifest gained one line, `tests/trial_locations.rs`, then at the end. The G1 edits in
`src/runtime_trial/host.rs`, `src/runtime_trial/mod.rs` and `src/groups_trial/invoke.rs` are
already in the 32-path overlay and must stay.

### G1 and G2 are different

| | G1: the value is **undecided** | G2: the value **fails** |
| --- | --- | --- |
| Example | The schema refers to a document that was not supplied | A required member is missing |
| `ob validate` | Exits 4 and says there is no verdict | Exits 1 and gives the location and keyword |
| Trial at `4255c1d` | Exits 2 and wrongly says the value does not satisfy its schema | Exits 2 with one sentence that is the same for every fault |
| Trial at 32 paths | Says it could not be decided. Still exits 2 and refuses the value | The same as at `4255c1d` |
| Trial at 33 and 35 paths, by default | The same as at 32 paths | **The same as at 32 paths** |
| Trial at 33 and 35 paths, with detail on | The same as at 32 paths | Adds the path and keyword under the same sentence. Still exits 2 |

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
- **A missing member is not named.** `{}` gives `at /: required`. `trial_locations` tests a missing
  member at the root and in a nested object.
- **The root is shown as `/`.** `ob validate -F json` gives `""`. `trial_alternatives` tests both. A
  member named `""` also has the path `/`, so the two look alike; no test covers that.
- **The keyword is not always the JSON `code`.** Under some `false` schemas, such as
  `"items": false`, the keyword is `items` where the code is `falseSchema`.
- **`anyOf` and `oneOf` can mislead.** When no alternative matches, only one alternative's problems
  are listed, without saying so. `trial_alternatives` tests this.
- **Long lists are cut.** Up to 11 problems are all shown; beyond that, 10 and a count. The
  length of a line has no limit.
- **It comes from a second check.** The refusal uses the SDK's `evaluate` and the detail uses
  `explain`. If the second does not also report a failure, or lists no problems, only the general
  sentence appears. The refusal stands either way.

## 1. Prepare a disposable checkout

Never apply the trial to a working checkout. Set these four values: three absolute
paths and a commit ID.

- `REPO` is the root of the `ob` repository.
- `COMMIT` is the ID of a local commit that contains the 35-path overlay and the matching manifest.
  This guide names none, because no commit of this candidate is recorded. **Do not use `d0a3fbd`:** it
  lacks the candidate's five files. The block below refuses the
  28-path checkpoint `4255c1d` and any 32-path or 33-path commit, including the one in `post218.log`.
  It also refuses a 35-path commit with the old `trial_locations.rs`, with the 7-test
  `pair_installed.rs`, or without either group test or the third-text test. Do not use a branch name
  or `HEAD`, because those move.
- `WORKSPACE` is the directory that contains `tools/scratch_build.py`.
- `WORK` must not exist yet. Put it in your workspace's scratch area.

```sh
export REPO=/abs/path/to/ob
export COMMIT=the-35-path-commit
export WORKSPACE=/abs/path/to/workspace
export WORK="$WORKSPACE/scratch/new-directory"
```

This block unpacks the commit, then applies only the patch and the overlay. You can paste it
into an interactive zsh. Continue only if it prints `prepared 35 paths`.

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

# This must be the 35-path overlay, not a 33-path or 32-path one or the 28-path checkpoint.
paths=$(grep -c . "$trial/MANIFEST.txt")
test "$paths" -eq 35 || { echo "not the 35-path overlay: $paths manifest paths"; exit 1; }
# The G1 edit, in three files.
for file in runtime_trial/host.rs runtime_trial/mod.rs groups_trial/invoke.rs; do
  grep -q InputUndecided "$trial/overlay/src/$file" || { echo "no G1 edit: $file"; exit 1; }
done
# The location change, in four files, and the two test files added at 35 paths.
for file in src/groups_trial/invoke.rs tests/same_sdk.rs tests/location_comparison.rs \
  tests/trial_locations.rs tests/trial_alternatives.rs tests/trial_member_names.rs; do
  grep -q OB_GROUPS_TRIAL_INPUT_DETAIL "$trial/overlay/$file" ||
    { echo "no location change: $file"; exit 1; }
done
# The updated trial_locations, not the one with 3 tests.
name=two_faults_of_different_kinds_are_both_located
grep -q "fn $name()" "$trial/overlay/tests/trial_locations.rs" ||
  { echo "old trial_locations: no $name"; exit 1; }
# The two group tests, in one file.
for name in a_stale_copy_does_not_replace_a_newer_revision \
  a_live_host_adds_one_group_and_keeps_it_through_two_refusals; do
  grep -q "fn $name()" "$trial/overlay/src/groups_trial/mod.rs" ||
    { echo "no group test: $name"; exit 1; }
done
# The third-text test.
name=an_installed_third_text_without_its_new_supplier_stops_before_any_call
grep -q "fn $name()" "$trial/overlay/tests/pair_installed.rs" ||
  { echo "no third-text test: $name"; exit 1; }
# The 7-test pair_installed is not part of this overlay.
name=a_links_key_and_not_the_check_decides_whether_a_supplier_is_used
if grep -q "fn $name()" "$trial/overlay/tests/pair_installed.rs"; then
  echo "wrong pair_installed: it has $name"; exit 1
fi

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

**Recorded for the 35-path overlay:**

- `prepare.sh` is this block with one addition. After it unpacks `COMMIT`, it copies in the three test
  files and the guide, and rebuilds the manifest from the overlay's sorted paths. It also expects `WORK`
  to exist already. Its checks, including those for the third-text test and the 35-path files, are the
  same as here. It takes `COMMIT` from the environment.
- `preparation.log` is the recorded output of `prepare.sh`: one line, `prepared 35 paths`. The script
  prints it only after all its checks pass. The line gives no commit ID, script name or directory, so
  its links to `prepare.sh` and `d0a3fbd` are inferred. The manifest that `prepare.sh` checks is the
  one it has just rebuilt, not one read from a commit.
- `reapply.log` starts with the full ID of `d0a3fbd`. It says: "Exact inert trial directory
  matches tested copy after applying the five-file candidate to the archive." That covers
  `experiments/runtime-trial/` only, with this guide as it was before this update.

**This block has no recorded run as written, from a commit that already has the 35 paths.** Run it whole
once such a commit exists.

**Recorded for earlier overlays:**

- `apply180.sh` holds this block from `cd "$WORK/ob"` onward, without the checks for the group tests
  and the third-text test. It was run on an archived copy of an uncommitted candidate, before the run
  in `replay180.log`.
- `post218.log` starts with the ID `a6ced8b5e9b7756c664d1c1e409144f8e5b8af3b` and `prepared 33 paths`.
  It also says that the complete activated archive matches the candidate. It does not show the
  commands, so it does not say which version of this block was run.

The last check also compares order. The manifest must end with these four lines, and the 31 lines
before them keep their order:

```text
tests/toolkit_recovery.rs
tests/trial_alternatives.rs
tests/trial_locations.rs
tests/trial_member_names.rs
```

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
unset OB_GROUPS_TRIAL_INPUT_DETAIL        # the trial_* tests set it for their own runs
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
    # The optional G2 detail, in three files. Without the flag each has 0 tests.
    for expected in trial_alternatives:5 trial_locations:6 trial_member_names:3; do
      name=${expected%:*}
      count=${expected#*:}
      listed=$(cargo test --offline --locked --test "$name" -- --list |
        grep -c ': test$') || true
      test "$listed" -eq "$count" ||
        { echo "$name has $listed tests, not $count"; failed=1; }
      cargo test --offline --locked --test "$name" || failed=1
    done
    python3 -I -B compare_modes.py "$CARGO_TARGET_DIR/debug/ordinary/ob" \
      "$CARGO_TARGET_DIR/debug/enabled/ob" "$WORK/modes" || failed=1
  fi
  cargo clippy --offline --locked --bin ob --test experimental_surface --test same_sdk \
    --test groups_trial --test named_validation --test groups_validate \
    --test project_api --test toolkit_recovery --test pair_installed \
    --test no_verdict --test runtime_undecided --test location_comparison \
    --test ordinary_names --test trial_alternatives --test trial_locations \
    --test trial_member_names -- -D warnings || failed=1
done
exit "$failed"
EOF
```

If your workspace has an environment setup file, source it from `$WORKSPACE` before you
paste the next block. Set `CARGO_HOME` only if the locked dependencies are in another
existing cache.

Set the environment **before** the wrapper, then run the script in the foreground. This one
wrapper run covers both builds and every test in `check.sh`. That includes the third-text test, through
`--test pair_installed`, but not the two group tests. Do not start another beside it.

```sh
cd "$WORKSPACE"
export CARGO_NET_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=2
export OB_CONFIG_DIR="$WORK/config"
python3 tools/scratch_build.py -- /bin/bash "$WORK/check.sh" > "$WORK/checks.log" 2>&1
echo "exit $?"
```

**Do not widen the selection.** A bare `cargo test` also runs `ob`'s other suites.

### The two group tests, in a separate run

`check.sh` does not select the group tests. Its `commands::tests::` step only compiles them, in the
enabled build. Run this block after the one above has finished, in the same shell. The last part of
`activate275.log` shows the output to expect, `1 passed` for each test. The `units.sh` kept with that log
has the same commands as this block.

```sh
cat > "$WORK/units.sh" <<'EOF'
set -eu
: "${CARGO_TARGET_DIR:?run this under the scratch wrapper}"
test -z "${CARGO_ENCODED_RUSTFLAGS:-}"    # it would override RUSTFLAGS
unset OB_GROUPS_TRIAL_INPUT_DETAIL
cd "$WORK/ob"
export RUSTFLAGS="${RUSTFLAGS:-} --cfg ob_runtime_trial"
failed=0
for name in a_stale_copy_does_not_replace_a_newer_revision \
  a_live_host_adds_one_group_and_keeps_it_through_two_refusals; do
  test="groups_trial::tests::$name"
  # A name that matches nothing would still exit 0.
  listed=$(cargo test --offline --locked --bin ob -- --list --exact "$test" |
    grep -c ': test$') || true
  test "$listed" -eq 1 || { echo "$test matches $listed tests, not 1"; failed=1; }
  cargo test --offline --locked --bin ob -- --exact "$test" || failed=1
done
exit "$failed"
EOF
cd "$WORKSPACE"
python3 tools/scratch_build.py -- /bin/bash "$WORK/units.sh" > "$WORK/units.log" 2>&1
echo "exit $?"
```

**Look for `1 passed` twice in `units.log`, and exit 0.** With the old `mod.rs`, or without the
flag, each `cargo test` would report `0 passed` and still exit 0. The script's count of listed tests
is there to make that case fail.

The store test makes a temporary directory in `$WORK/ob` and removes it when it ends. A run that is
killed can leave it there.

## 3. Check the counts, not just exit 0

A filter that matches nothing still passes. So does an added test built without the flag, which
has 0 tests. The scripts check this only for the three `trial_*` files and the two group tests; check
the other counts yourself.

### Recorded: the complete run of the 35-path overlay

`activate275.log` covers all 35 files, on the archive of `d0a3fbd` with the candidate on top. Every test
and comparison counted here passed, and `reapply.log` repeats the totals:

| Run | Ordinary | Enabled | Notes |
| --- | --- | --- | --- |
| `check.sh`, tests | 26 | 89 | The 78 of `pub240.log`, less the old 3 in `trial_locations`, plus the 14 below |
| `trial_alternatives`, part of the 89 | - | 5 | New |
| `trial_locations`, part of the 89 | - | 6 | It had 3 before |
| `trial_member_names`, part of the 89 | - | 3 | New |
| `pair_installed`, part of the 89 | - | 4 | Unchanged |
| `check.sh`, comparisons | - | 23 of 23 | Not tests, so not part of the 89 |
| `units.sh`, the two group tests | - | 2, as `1 passed` twice | Run after `check.sh`, so not part of the 89 |

- **Lint and formatting:** clippy finished in both builds with no warning or error. The log reaches
  `CHECKING ordinary` with no formatting difference shown.
- **Files:** the log starts with a SHA-256 hash for each of the 35 files, the manifest, the patch, this
  guide, `Cargo.lock` and the two patched files. `reapply.log` says "All 35 manifest paths match after
  tests". It gives the same hashes for the manifest, the patch and the guide.
- **This guide has changed since.** Both logs have its hash from before this update,
  `675fe8bc9e31ce5f74cd92a149d84b2ad014ee3e7f79453617ba90945b49101e`. No check in section 2 reads it.
- **Commands:** the `check.sh` and `units.sh` kept with the log have the same commands as section 2.
  The log does not print them.
- **Commit:** `activate275.log` names none. The link to `d0a3fbd` comes from `reapply.log`.
- **Not in either log:** an overall exit status, the output of `prepare.sh` (`preparation.log` has it), and
  any commit that contains the candidate.

In a new run, look for the third-text test by name in `checks.log`. A total of 92, with 7 in
`pair_installed`, means that the wrong `pair_installed.rs` was used. Keep the 2 apart from the 89. If
`check.sh` gives 91, its selection was changed.

### Supplemental: the enabled run of the three files

`detailrun270.log` is **not a complete run and not a run of this overlay**. `detailrun270.sh` tested five
files of another source tree, with the flag on and one test at a time. Every test passed:

| File | Passed | In the 35-path overlay? |
| --- | --- | --- |
| `trial_alternatives` | 5 | Yes, with the same hash |
| `trial_locations` | 6 | **No.** The overlay has the formatted version |
| `trial_member_names` | 3 | Yes, with the same hash |
| `location_comparison` | 3 | That path is in it. Compare the file's hash with the log's |
| `pair_installed` | 7 | **No.** The overlay has the version with 4 tests |

- **Formatting failed.** The log shows one difference, in `trial_locations.rs`. The script therefore
  returns a failure, although the log prints no exit status.
- **Lint:** clippy ran with `-D warnings` on the `ob` binary and these five files, in the enabled build
  only. It finished with no warning or error.
- **Not covered:** the ordinary build, the 23 comparisons, the group tests, the other suites, section
  1's preparation and any commit.

`activate275.log` replaces this record for the overlay. Do not add these counts to any total.

### Recorded: the complete run of the 33-path overlay with the third-text test

`pub240.log` covers all 33 files of that overlay, with the formatted `pair_installed.rs` and the old
`trial_locations.rs`. **It is not a run of the 35-path overlay.** Every test and comparison counted here
passed:

| Run | Ordinary | Enabled | Notes |
| --- | --- | --- | --- |
| `check.sh`, tests | 26 | 78 | The earlier 77 and the third-text test |
| `pair_installed`, part of the 78 | - | 4 | It had 3 before. Every other check has its earlier count |
| `check.sh`, comparisons | - | 23 of 23 | Not tests, so not part of the 78 |
| `units.sh`, the two group tests | - | 2, as `1 passed` twice | Run after `check.sh`, so not part of the 78 |

- **Lint and formatting:** clippy finished in both builds with no warning or error. The log reaches
  `CHECKING ordinary` with no formatting difference shown.
- **Exit status:** the log does not print one. `pub240.sh` runs `check.sh`, `units.sh` and a last
  hash step, and stops at the first that fails. The log has the last hashes, so both scripts
  returned 0.
- **Files:** apart from `pair_installed.rs` and this guide, every file hash at the start of the log is
  the same as in `state214.log`. The hash of this guide is from before this update.
- **Not in the log:** a commit, section 1's preparation, and the text of `check.sh` and `units.sh`.
  The order and counts match section 2 of the 33-path guide.

### Preliminary: the third-text test before formatting

`pub233.log` is **not a checkpoint run and not a complete run**. It built a source tree that already
had the test. It shows no commit and no preparation, commands or exit status.

| Check | What the log shows |
| --- | --- |
| Formatting | **One difference**, in the last `assert!` for `countFirst`. The overlay file has since been formatted |
| `pair_installed` | 4 passed, including the third-text test and its control, which answered 4 |
| `same_sdk` | 4 passed |
| Lint | **No result.** The log ends while dependencies are still being checked |

`pub240.log` replaces this record. Do not add these counts to any total.

### Recorded: the complete run before the third-text test

`state214.log` covers all 33 files with the current `mod.rs`, **but the old `pair_installed.rs` with
3 tests**:

- **Tests:** 26 passed in the ordinary build and 77 in the enabled build. Each check has the same
  count as in `replay180.log`.
- **Comparisons:** 23 of 23 held.
- **Group tests:** after the main checks, each of the two passed alone, as `1 passed` twice.
- **Lint:** it finished in both builds with no warning or error in the log.
- **Formatting:** the log reaches `CHECKING ordinary` with no difference shown.
- **Not in the log:** its commands, the preparation and an overall exit status.

`post218.log` is a separate check of a commit, described in section 1. Its hashes for the 33 files, the
manifest, the patch, this guide, `Cargo.lock` and the two patched files are the same as in
`state214.log`. That ties the run's files to the commit. **It ran no tests**, and both hashes of this
guide are from before this update.

### Recorded: the targeted run of the updated `mod.rs`

`statecheck207.log` is the first record of the two group tests. `statecheck207.sh` ran these commands,
in the enabled build only:

```sh
export RUSTFLAGS="--cfg ob_runtime_trial"
cargo fmt --all -- --check || failed=1
cargo test --offline --locked --bin ob -- groups_trial::tests:: || failed=1
cargo test --offline --locked --test groups_trial -- one_build_serves_equal_groups_that_share_an_operation_key || failed=1
cargo clippy --offline --locked --bin ob --test groups_trial -- -D warnings || failed=1
```

They are here to show what was run; section 2 does not need them. To repeat them, put them in a
script that starts like `units.sh` and run it under the wrapper in the same way.

| Check | Result | What it covers |
| --- | --- | --- |
| `groups_trial::tests::` | 9 passed, 0 failed | The 7 earlier unit tests and the 2 new ones |
| `one_build_serves_equal_groups_that_share_an_operation_key` | 1 passed of 12 | One built `ob`, run as a process, serves two registered groups that share an operation key and a command name, each with its own native |
| Clippy with `-D warnings` | Finished with no warning or error | The `ob` binary and `tests/groups_trial.rs`. **Not the unit tests**: `--bin ob` does not compile them |
| `cargo fmt` | No difference in the log | Formatting only |

- **This is not a run of section 2.** It has no ordinary build, no 23 comparisons and none of the
  other suites. Do not add its counts to the 26 and 77. The process test is one of the 77.
- **It does not test section 1.** The run used a trial source tree that already had the files in
  place. The log shows no commit and no application of the overlay. Of the overlay's files, only
  `mod.rs` was compared with the tree.
- **The log does not print an exit status.** The script returns a failure if any check fails, and
  the log shows no failed check.

The same script then ran other suites, after the line `Separate supplemental hosts` in the log. They
are not evidence for the group tests; see "Separate: later supplemental suites" below.

The next four records are about earlier files. None of those logs is evidence for the group tests or
the third-text test.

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

The log's hashes are for the 32-path files. For the current files, use those in `activate275.log`, except
for this guide, which has changed since.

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

`replay180.log` records one run of all 33 files, **including the location change** and with the old
`mod.rs`. Its counts for section 2's `check.sh`:

- **Tests:** 26 passed in the ordinary build and 77 in the enabled build. The 77 are the 74 of
  the 32-path run, with the same count for each check, and the 3 `trial_locations` tests below.
- **Comparisons:** 23 of 23 held.
- **Formatting and lint:** the log reaches `CHECKING ordinary`, which follows the formatting
  check. Clippy then finished in both builds with no warning or error.
- **Exit status:** the wrapper exited 0. This was reported with the run; the log does not print
  it. `replay180.sh` returns a failure if `check.sh` or the supplemental `host_values` checks fail.

The log lists a SHA-256 hash for each of the 33 files, the manifest, the patch, `Cargo.lock` and
the two patched files. Its hash for this guide is from before the results were written here. Its
hash for `src/groups_trial/mod.rs` is for the old file. The hash of the updated file is in
`statecheck207.log`, `state214.log` and the section on the two group tests.

These were unoptimized builds on one machine. The run is not evidence about HTTP or production
use, and it tests no line, column or offset for the trial, because the trial reports none.

| `trial_locations` test | What it checks |
| --- | --- |
| `a_fault_in_an_array_item_is_located` | `/request/parts/1/label` and `minLength` are named with detail on; only the general sentence appears with it off |
| `a_fault_in_a_nested_object_is_located` | The same for `/request/options/tags` and `uniqueItems` |
| `a_valid_nested_input_is_answered` | A valid input is still answered with detail on |

The updated file keeps these three tests, makes them stricter and adds three. This log is not evidence
for the updated file.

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

### Separate: later supplemental suites

The last part of `statecheck207.log` is **not about the two group tests and not in any count above**.
It ran four test files with the flag on, and every test passed:

| File | Passed | In the overlay? |
| --- | --- | --- |
| `host_values` | 6 | No. The earlier runs above had 5 tests |
| `http_values` | 5 | No |
| `same_sdk` | 4 | Yes. This repeats the enabled build's count |
| `trial_locations` | 3 | Only the path. This repeats the count of the old file, which had 3 tests |

A separate clippy run of the `ob` binary and these four files finished with no warning or error. The
log gives a hash for each file. The run used the copies of `same_sdk` and `trial_locations` in the
source tree, and the script did not compare those with the overlay.

`host_values.rs` and `http_values.rs` are not included here, so this guide draws no conclusion from
their results. Section 2 does not run them. Do not copy them into the overlay either.

### Read the results separately

- **G1 needs all 4 tests in `no_verdict` and `runtime_undecided`.** The `intended_parity_...`
  test alone would also pass if the trial wrongly accepted undecided values. The
  `historical_...` test rules that out; despite its name, it asserts the behavior after the fix.
- **G2 is still open, and a pass does not fix it.** `location_comparison` pins the default: the
  same sentence for every fault. Where its comments call a fact `omitted`, that is the default,
  not the run with detail on. A failure means that something changed on one side, or that a valid
  input is no longer accepted. It says nothing about G1.
- **The three `trial_*` files cover only the optional detail.** A pass shows that the faults they try
  are located on request and that the default is unchanged for them. `trial_alternatives` also pins
  what the detail leaves out, so its pass is not parity.
- **The 23 comparisons cover neither gap and not the detail.** They compare ordinary commands and
  the trial's markers in the two builds, with the variable unset.
- **The two group tests and the third-text test are about neither G1 nor G2.** The first two cover
  registrations and refusals, and the third covers a missing supplier. A pass leaves G2 exactly as
  open as it was.

Run as an ordinary user. As root, the test of recovery from an unreadable state directory
passes without showing anything.

## 4. Record and roll back

Keep `COMMIT`, `rustc -V`, `check.sh`, `checks.log`, `units.sh` and `units.log`, with a SHA-256
hash of each of the 35 files, the manifest and the patch. If the wrapper reports that it kept any
output, record that path too. The two binaries belong to the temporary target; rerun the script to
rebuild them.

**To roll back, delete `$WORK`** once you have saved what you need. `REPO` was only read.

If the trial was ever applied elsewhere, reverse `hook.patch` and delete the paths in the
manifest **of the commit that was applied**: 35 for this candidate, 33 for the overlays before it with
any version of `mod.rs` or `pair_installed.rs`, 32 for the overlay before those, 28 for `4255c1d`. An
older manifest would leave added tests behind. Do this only if the collision check passed before the trial was applied. Otherwise the overlay may have replaced a
file that deletion will not bring back.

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
never evidence that `ob` ran a graph. The same holds for the stop in the third-text test: the
test's runner refuses the missing supplier, not `ob`.

The four test files added at 32 paths, which hold 8 tests, and the three `trial_*` files all run the
built `ob`. `trial_member_names` also calls the evaluator in the test process, to compare its paths.
None of them runs a graph.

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

### This candidate

- **Its complete run is tied to no commit of its own.** The tested tree was the archive of `d0a3fbd` with
  five files put on top. Section 1 still needs a run from a commit that contains them.
- **The match with `d0a3fbd` is recorded only for the trial directory.** For the rest of the tree, the
  logs give hashes of `Cargo.lock`, `Cargo.toml` and `src/main.rs` only, the last two as patched.
- **It is one run,** of unoptimized builds on one machine, with no overall exit status in the log.

### The third-text test

- **Its first complete run is tied to no commit.** `pub240.log` identifies its files by hash only. The
  test passed again in `activate275.log`, with the same file hash.
- **Its check in section 1 is recorded only for the assembled archive.** `prepare.sh` has the same check
  and printed `prepared 35 paths` (`preparation.log`), so the check passed there. Section 1 as written,
  from a commit that contains the candidate, has no recorded run.
- **No test counts opened calls.** That none was opened is read from the runner's source; the test
  shows only the stop and the empty records.
- **The third-text test covers one missing supplier.** It goes from revision 1 straight to the third
  text and links new suppliers. It does not cover a supplier chosen for one revision and kept for the
  next, or a supplier refused because of its kind.

### The two group tests

- **No recorded lint covers them.** The clippy steps in section 2 and in the targeted run do not
  compile unit tests. Formatting is checked, because `cargo fmt` reads the whole file.
- **The script behind their run in `state214.log` is not kept with it.** The log's order and counts
  match `units.sh`.
- **Still open for registrations:** concurrent refresh, lock isolation, and a name that is removed
  and registered again at revision 1.
- **What their pass does not show** is listed with the tests' intent, near the top.

### G2

**G2 is open. This candidate adds tests about it but no fix.** By default the trial still gives one
sentence for every fault, and the optional detail is not parity with `ob validate`. The entries on
G2 coverage and on the detail's limits below still stand.

### Earlier and general gaps

- **The first 33-path run is tied to no commit.** `replay180.log` identifies its files by hash only.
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
  of ASCII. The three `trial_*` files add nested faults, two faults at once, missing members,
  alternatives, the root and unusual member names. All of them are on the input side only.
- **Some limits of the detail are still untested:** `false` schemas, two members missing from one
  object, a member named `""`, several problems within one alternative, more than 11 problems and
  incomplete detail.
- **`trial_locations` leaves the wording of the detail open.** It needs each path and keyword, in any
  words. The other two `trial_*` files pin the whole message.
- **`evaluate` and `explain` were not compared in the SDK source,** which is not included here.
- **Section 2 does not select some trial tests:** the 7 earlier unit tests in `groups_trial::tests`,
  6 in `groups_trial` (including the one for a damaged registration), and 1 each in
  `named_validation` and `groups_validate`. Clippy compiles all but the unit tests without
  running them. The 7 unit tests passed in the targeted run; it did not run the other 8.
- **No test covers a recovery that fails partway.** That caveat was read from the source.
- **The overlay has no HTTP comparison.** No file in it serves or calls these operations over
  HTTP, so nothing in it compares an HTTP host with `ob` or the in-process callers.
  `generated.obi.json` came from OpenAPI, but the tests only read it as data. The supplemental
  `http_values` is outside the overlay and does not fill this gap here.
- **No independent party.** The publisher OBIs are synthetic, and the hand-wired caller
  is test code that shares its natives with `Route::call`.
- **The core text is not included.** Documents declare OpenBindings `0.2.0` and are judged
  by the SDK revision pinned in `Cargo.toml`. Nothing here was checked against the core.
- **Some comments cite files outside this set:** `REVIEW.md`, `ACTORS.md`, `AC14-MAP.md`,
  `api_vs_app.rs`, `pair_ordinary.rs` and `second_pair.rs`. No check above needs them.
- **The run records are not part of the overlay.** `id143.log`, `gap138.log`, `trial149.log`,
  `replay156.log`, `replay156.sh`, `locrun165.log`, `locrun173.log`, `apply180.sh`, `replay180.sh`,
  `replay180.log`, `statecheck207.sh`, `statecheck207.log`, `state214.log`, `post218.log`,
  `pub233.log`, `pub240.sh`, `pub240.log`, `detailrun270.sh`, `detailrun270.log`, `prepare.sh`,
  `preparation.log`, `check.sh`, `units.sh`, `activate275.log`, `reapply.log`, `HOST-EVIDENCE.md`
  and `STATE-REVIEW.md` are kept separately. You do not need them to follow sections 1 and 2; their
  results are summarized here. A pass supports only the behavior listed above.
