# Distribution rehearsal

`tools/distribution.py` rehearses the distribution of a locally built `ob`
binary. It stages an archive with `SHA256SUMS` and a provenance record, then
installs, upgrades and rolls back inside a directory you name. It signs
nothing, has no network or publishing code and leaves every guard in
[RELEASING.md](../RELEASING.md) as it is. It needs Python 3.11 or later and
nothing outside the standard library.

## Targets

| Target | Runner | Readiness |
| --- | --- | --- |
| `aarch64-apple-darwin` | `macos-15` | Required |
| `x86_64-pc-windows-msvc` | `windows-2025` | Required |
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` | Required |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | Required |
| `x86_64-apple-darwin` | `macos-15-intel` | Optional |
| `aarch64-pc-windows-msvc` | `windows-11-arm` | Optional |

An optional target is included when it qualifies. Its failure alone cannot
block readiness.

The runner column assumes that `macos-15` runs on arm64 and `macos-15-intel`
on x86_64, that `windows-11-arm` and `ubuntu-24.04-arm` are available to
public repositories, and that `actions/setup-python`,
`dtolnay/rust-toolchain` and Git Bash work on each image. Confirm these on the
first run. The tool reads the runner's native architecture itself, so a wrong
assumption shows as `emulated` or `untested`.

## Results

Each run records how the binary was built and how the runner ran it. The
runner is the machine running the rehearsal. For an external binary it need
not be the machine that built it.

| Term | Meaning |
| --- | --- |
| native | The binary's header, the runner's operating system and its native architecture all name the target. |
| emulated | The operating system matches and the native architecture differs, as under Rosetta or x64 emulation on Windows on Arm. |
| unknown | The operating system matches and no probe gave positive evidence of the native architecture. The checks still run. |
| untested | This runner cannot run the binary, so nothing that needs it ran. |
| in-tree | The binary sits under the checkout's `target` directory. |
| external | The binary sits anywhere else. Its build is always unrecorded. |
| native build | With `--built-here`, the binary is in-tree and `rustc -vV`, run in the checkout on this runner, reports the target as its host. |
| cross-build | The same, with another host reported. |
| unrecorded build | The run was given no `--built-here`. |

The native architecture comes from `hw.optional.arm64` on macOS,
`IsWow64Process2` on Windows and `uname` on Linux. On macOS, arm64 needs the
key to read 1, and x86_64 needs it to read 0 or be absent while the tool runs
as x86_64. A probe that fails or gives anything else yields `unknown`.

The verdict is `qualified` when every check passes with native execution and
a native build, and `not-qualified` when every check passes in any other
case, `unknown` execution included. A failed check gives `failed`, and a
runner that cannot run the binary gives `untested`. The tool exits 0 for
`qualified`, and for `not-qualified` without `--require-native`. It exits 1
otherwise, and 2 when it cannot start, for example with an unusable `--work`.

## What a run checks

- The binary's ELF, Mach-O or PE header names the target, and `Cargo.toml`
  keeps `publish = false`.
- With `--built-here`, `rustc` is the toolchain `rust-toolchain.toml` pins.
- Staging the same build twice gives identical archive, provenance and
  checksum bytes. Archives are `.tar.gz` on macOS and Linux and `.zip` on
  Windows. Each holds `ob` or `ob.exe` and `LICENSE` under one top directory
  with fixed timestamps and owners.
- A tampered archive and a version that `SHA256SUMS` does not list are
  refused, and the refused installs write nothing.
- A clean install into a new prefix verifies the checksum, unpacks only the
  expected regular files and prints the pinned version with `ob --version`.
- `ob --help`, `ob show`, `ob init`, `ob validate` and `ob kind` exit as
  expected.
- `ob validate` refuses a 0.1.0 document with `ERR_UNSUPPORTED_VERSION` (exit
  3), and `ob fmt` refuses it. The document is unchanged afterwards.
- An upgrade from a predecessor, a rollback and a second upgrade each leave
  `bin` running the expected build, and the predecessor stays installed.
- The sentinel 0.1 settings and project are unchanged at the end, and the
  project gains no files.

Every command runs with `OB_CONFIG_DIR` naming the sentinel settings folder
in `--work`. With that variable set, `ob` keeps all its per-user state in the
folder it names (`ob context --help`). `HOME`, `USERPROFILE`, `APPDATA`,
`LOCALAPPDATA`, the XDG directories and the temporary directory point inside
`--work` as well. No other `OB_` variable and no proxy variable is passed.
The caller's `OB_CONFIG_DIR` is replaced, and the tool never writes to it.

An install keeps each version in `versions/<label>` and copies the active one
to `bin` with one rename. `state.json` records the active and previous
versions, which rollback swaps.

## In CI

The `Distribution check` workflow runs on pull requests to `release/0.2`
that change `src/`, the Cargo manifest or lock file, the toolchain pin,
`LICENSE`, the tool, its tests, the workflow or `ci.yml`, whose action pins
the tests compare. It reads the repository with read-only permissions, uses
no secrets, uploads nothing and pins its actions to the commits `ci.yml`
uses. Each target builds in-tree with `cargo build --locked --release
--target <target>` on its own runner and runs the rehearsal with
`--built-here` and `--require-native`. The report stays on the runner, and
the job log carries it in full.

Each target reports its own job result. The four required targets run as
ordinary jobs. The two optional targets run with `continue-on-error`, so
their failure does not fail the workflow run. Readiness is read from the four
required results.

## Local replay

Run the tests, build, then rehearse into a new directory outside the
checkout.

```sh
python3 -B tools/test_distribution.py
cargo build --locked --release --target aarch64-apple-darwin
python3 -B tools/distribution.py \
  --binary target/aarch64-apple-darwin/release/ob \
  --work /tmp/ob-rehearsal --built-here --require-native
```

Without `--built-here`, the build is unrecorded and the verdict is at best
`not-qualified`. `--binary` accepts any build, so you can replay one from CI
or another machine. Such a binary is external, and its build stays
unrecorded. `--target` names the triple when the header alone does not
settle it. `--predecessor` takes an earlier Rust build of `ob` to upgrade
from. `--work` must be new or empty. It may neither sit inside nor contain
the checkout, the binary's directory, the caller's `OB_CONFIG_DIR` or a usual
per-user `ob` config folder. The tool leaves it in place for inspection, with
`report.json` at its top. Delete it when you are done.

## Limits

- Nothing is signed, and no signature is verified.
- The archive carries the first-party `LICENSE` only. Dependency licenses and
  notices are not assembled.
- The 0.1 document, settings and project are synthetic sentinels. The Go 0.1
  release wrote none of them.
- Without `--predecessor`, the upgrade replaces the build with a copy of
  itself under another label, so it exercises the switch alone.
- No command that reads or stores context runs, so the keychain and the file
  store go unexercised.
- Commands run with `OB_CONFIG_DIR`, the home, XDG, AppData and temporary
  variables inside `--work`. A location those variables do not govern is not
  redirected.
- The sentinel check compares the sentinel settings and project alone. Real
  settings are not read.
- Network access is not blocked. Proxy variables are removed from the
  environment.
- On Linux, a process under user-mode emulation reports the emulated
  architecture as native.
- On macOS, a kernel without the `hw.optional.arm64` key counts as x86_64.
- `--built-here` records the caller's statement of the build command. The
  binary itself does not prove it.
- `rustc -vV` runs on the runner at rehearsal time, and the build record
  names that toolchain.
- Archive bytes are reproducible on one host. Another zlib can compress
  differently.

Signature and channel procedures are left to a companion document, and
migration guidance is separate work. Repeat the rehearsal on the final
dependency and toolchain pins before a release.
