# Legacy transition qualification

`tools/legacy_transition.py` qualifies the move from the `ob` v0.1.0 release
to a local `ob` 0.2 build. It reads one release archive from disk, checks it
against a pinned SHA-256 and runs the 0.1.0 binary from it and the new build
inside a directory you name. It downloads, signs and publishes nothing. It
needs Python 3.13, the standard library and `tools/distribution.py`, whose
target, header, host, install and rollback code it reuses. The
`Distribution check` workflow fetches the public archives and runs it, as
[In CI](#in-ci) describes.

## Scope

This is a rehearsal on synthetic data in a scratch directory. It migrates no
real project, settings or credentials. The credential markers it writes are
synthetic, and no command it runs reads or stores credentials. It installs
no package through Homebrew or any other package manager, and the tool
itself writes only inside `--work`. A `qualified` verdict shows that
the new build refuses a 0.1 project unchanged and that a rollback to 0.1.0
can use that project again. Guidance for people who use 0.1 is in
[migrating-from-0.1.md](migrating-from-0.1.md).

## Archives

| Target | Archive |
| --- | --- |
| `aarch64-apple-darwin` | `ob_0.1.0_darwin_arm64.tar.gz` |
| `x86_64-apple-darwin` | `ob_0.1.0_darwin_amd64.tar.gz` |
| `x86_64-pc-windows-msvc` | `ob_0.1.0_windows_amd64.zip` |
| `x86_64-unknown-linux-gnu` | `ob_0.1.0_linux_amd64.tar.gz` |
| `aarch64-unknown-linux-gnu` | `ob_0.1.0_linux_arm64.tar.gz` |
| `aarch64-pc-windows-msvc` | Unavailable |

The tool pins each name with the SHA-256 that `legacy-checksums.txt` lists,
and the tests compare the two. ob 0.1.0 had no Windows arm64 release. For
`aarch64-pc-windows-msvc`, named with `--target` or inferred from the
`--binary` header, the tool prints `unavailable` and exits 2 before it reads
the archive. No other archive stands in for it.

## Before anything runs

1. `--binary` must be a regular file whose ELF, Mach-O or PE header names the
   target. Without `--target`, the header picks the target.
2. `--archive` must carry the target's pinned name and be a regular file of at
   most 64 MiB. The tool reads it into memory once and compares its SHA-256
   with the pin before anything parses it.
3. Exactly one archive entry may have `ob` as its last path component, or
   `ob.exe` on Windows, in any letter case. It must be a regular file named
   exactly `ob` or `ob.exe` at the root. Only that entry is read, into memory,
   and nothing is extracted. Links, directories, nested or dotted names and
   repeats are refused.
4. The payload header must name the target, and the payload must differ from
   `--binary`.
5. `--work` must be new or empty. It may neither sit inside nor contain the
   archive's directory, the binary's directory, the checkout, the caller's
   `OB_CONFIG_DIR` or a usual per-user `ob` config folder.

Links and special files given as `--archive` or `--binary` are refused. A
refusal at any of these steps exits 2 and writes nothing.

With `--verify-only` and `--target`, the tool runs step 2 alone and parses
nothing. It prints `verified` with the pinned SHA-256 and exits 0, or exits 2
for a mismatch, a wrong name or an unavailable target. It takes no
`--binary` or `--work`.

## The run

Both builds are written to `install/versions/<label>` in `--work`, and
`install/bin` holds a copy of the active one, as in the distribution
rehearsal. Every command runs by the absolute path of `install/bin/ob` after
a check that its SHA-256 is the active build's.

1. 0.1.0 is activated. `ob --help` exits 0 and mentions init. In the legacy
   project, `ob init`, `ob create api.json -o old.json` and `ob validate
   old.json --strict --skip-roles` exit 0, and the last reports `0.1.0`. The
   tool then snapshots the project, `OB_CONFIG_DIR` and home.
2. The upgrade activates the new build. `ob --version` names a 0.2 version.
   `ob validate old.json` exits 3 with `ERR_UNSUPPORTED_VERSION`, and `ob fmt
   old.json` exits 3. The snapshots still match.
3. In its own project, the new build runs `ob init new.json --name Stock`, `ob
   source add new.json api --from api.json`, `ob source pull new.json api`,
   `ob validate new.json` and `ob show new.json`, and each exits 0. The
   snapshots still match.
4. The rollback reactivates 0.1.0. `ob --help` and the strict validate pass
   again, and the snapshots match at the end.

The legacy project must stay entry for entry as the snapshot found it. In
`OB_CONFIG_DIR` and home a changed or removed entry fails, and an added one is
noted. Both installed versions, `--archive` and `--binary` must be unchanged
at the end. A one-byte change to the verified archive bytes must fail the pin
check. No command output may hold the synthetic credential. A failed check
stops the steps after it, and the end checks still run.

## Isolation

Each command gets an environment built afresh. It names `OB_CONFIG_DIR`,
`HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, the XDG directories and the
temporary directory inside `--work`, holds `install/bin` alone in `PATH` and
sets a fixed user name and the C locale. Proxy variables name the closed
loopback port `127.0.0.1:9`. On Windows `SYSTEMROOT` and `WINDIR` are passed
as well, since a process needs them to start. Nothing else is inherited, so
tokens and agent sockets in the caller's environment stay out. The folder
variables redirect only software that reads them. The settings and credential
files in `OB_CONFIG_DIR` and home are synthetic markers, and the OpenAPI input
names a loopback server. No command reads or stores credentials.

## Results

| Verdict | Meaning | Exit |
| --- | --- | --- |
| qualified | Every check passed with native execution. | 0 |
| not-qualified | Every check passed under emulation or with an unknown native architecture. | 1 |
| untested | This runner's operating system differs from the target's, so only the archive and header checks ran. | 1 |
| failed | A check failed. | 1 |

Execution is native, emulated, unknown or untested as
[distribution.md](distribution.md) defines it. The tool exits 2 when it
cannot start and for an unavailable target. It leaves `--work` in place with
`report.json` at its top, which holds the checks, notes, each command with
its output cut to 4000 characters and the limits. Delete it when you are
done.

## In CI

Every job of the `Distribution check` workflow runs
`tools/test_legacy_transition.py`. On the five targets with an archive, the
job then takes these steps after the distribution rehearsal. They run only
when every earlier step of the job succeeds.

1. It makes the new directory `ob-legacy-archive` in the runner's temporary
   directory and fetches the target's archive from
   `https://github.com/openbindings/ob/releases/download/v0.1.0/<archive>`
   with `curl`. curl ignores any `.curlrc`, sends no credentials, allows HTTPS
   alone, redirects included, and stops at 64 MiB or 5 minutes.
2. It runs the tool with `--verify-only`, so the archive must match its pin
   before anything parses or runs it.
3. It qualifies the in-tree release build against the archive, with `--work`
   in the new directory `ob-legacy-transition` beside `ob-legacy-archive`,
   and writes the tool's last line to the job summary.

Python runs with `-I` by the absolute path `actions/setup-python` reports,
which `cygpath` converts for Git Bash on Windows. The steps run from the
`candidate` checkout like the rest of the job. The archive, the report and
the log stay in the runner's temporary directory and are not uploaded. The
x86_64 macOS target is optional, as [distribution.md](distribution.md#in-ci)
describes.

For `aarch64-pc-windows-msvc` the job fetches and runs nothing, and the job
summary states that the transition is untested there because ob v0.1.0 had
no Windows arm64 release. The fetch needs network access to GitHub, and a
failed fetch or pin check fails the job. If the job fails before the tool's
last line reaches the summary, the transition is untested on that target.

## Running

Run the tests, verify the archive, then qualify it into a new directory
outside the checkout and the inputs' directories.

```sh
python3 -B tools/test_legacy_transition.py
python3 -I tools/legacy_transition.py --verify-only \
  --target aarch64-apple-darwin \
  --archive /path/to/ob_0.1.0_darwin_arm64.tar.gz
python3 -I tools/legacy_transition.py \
  --archive /path/to/ob_0.1.0_darwin_arm64.tar.gz \
  --binary target/aarch64-apple-darwin/release/ob \
  --work /tmp/ob-legacy-transition
```

## Tests and fixtures

The tests build synthetic `.tar.gz` and `.zip` archives in a temporary
directory and pin their digests for one test at a time. The fake builds are
byte strings with ELF or PE headers. A stand-in for `distribution.run`
answers as the two builds would and writes the files they would write, so no
`ob` binary runs and nothing touches the network. The tests cover the pins
and `legacy-checksums.txt`, the Windows arm64 refusal, tampered, misnamed,
linked and oversized archives, `--verify-only`, ambiguous and irregular
payload entries, header and placement checks, the environment, snapshots and
whole runs. The whole runs include a preview that rewrites the legacy
document, accepts it or changes settings, a changed install, a leaked
credential, emulation and another operating system. Further tests read the
workflow and check the trigger paths, the archive names in the matrix, the
fetch, its order with the pin check and the run, and the Windows arm64
summary. No test reads a real archive.

## Limits

- The pins come from `legacy-checksums.txt`. No signature is verified.
- ob 0.1 has no `--version`. Its identity rests on the archive pin and the
  SHA-256 of the installed copy.
- The settings and credential markers and the OpenAPI input are synthetic.
  ob 0.1 `init` and `create` make the 0.1 project from them.
- No command that reads or stores credentials runs, so the keychain and the
  credential store go unexercised.
- Child processes are not sandboxed. Writes outside `--work`, network calls
  and keychain calls that `ob` makes on its own go undetected.
- The folder variables redirect only software that reads them. Windows
  known-folder APIs and system credential stores do not follow them.
- Network access is not blocked. Proxy variables name a closed loopback port,
  and the OpenAPI server is loopback.
- Snapshots compare entry types, file modes and SHA-256. Timestamps and
  extended attributes are ignored.
- Each command has 60 seconds to finish.
- On Linux, a process under user-mode emulation reports the emulated
  architecture as native.
- On macOS, a kernel without the `hw.optional.arm64` key counts as x86_64.
