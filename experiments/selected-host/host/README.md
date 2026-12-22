# host13: generic pipe host (experiment)

It makes no public syntax or protocol decisions and adds no public `ob`/SDK
API. The crate is standalone with `publish = false`. It depends on the SDK at
the same git pin (`66da8938`) as `../reference/validate`, and the binary also
uses `ctrlc` (termination feature) and `libc`. `nix` is a dev-dependency.

```
host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE   < input > output
```

```json
{"entries":[{"name":"check","operation":"validate","program":"/absolute/provider","args":["validate"],"mode":"pipe"}]}
```

## Flow

0. Bootstrap, while still single-threaded: every descriptor above 2 that the
   caller left open is marked close-on-exec (`src/bootstrap.rs`, listing
   `/dev/fd` on macOS or `/proc/self/fd` on Linux). If that fails, the host
   refuses to run. Then SIGINT, SIGTERM and SIGHUP are installed as
   cancellation through `ctrlc`.
1. `OBI_FILE` and `TRUSTED_CONFIG_FILE` must be **regular files**, checked
   before and after a non-blocking open. A FIFO, device or directory is
   refused at once. The files are read with `pread` up to a byte bound, so a
   path that aliases host stdin does not move its offset.
2. `config::parse` admits the config through the SDK parser (1 MiB, depth 8)
   and refuses any duplicate member. It then checks every entry: closed fields,
   required `name`/`operation`/`program`/`mode`, `mode` = `pipe`, string `args`,
   positive limits within the ceilings, and unique names. `program` must be
   absolute and resolvable. Its canonical (symlink-free) target must be an
   executable regular file and not this host. Hard links are caught by
   comparing device and inode.
3. `registry::conformant` uses the OBI only if `validate_document` proves it
   conformant.
4. `Registry<H>` registers every entry. The SDK resolves `operation` (a key
   or alias) to its canonical key. Exposure names must be unique, and so must
   canonical operations. Steps 1–4 must all succeed before anything runs.
   `EXPOSURE` then selects exactly one entry, with no fallback and no retry.
5. `pipe::run` starts that program by its canonical absolute path with the
   configured args, an **empty environment** and cwd `/`. It streams stdin to
   the program and the program's stdout back.

`Registry<H>` is generic and knows no applications or processes. The CLI uses
`H = config::Entry`, and `tests/registry.rs` uses typed native closures. The
library (`config`, `registry`, `pipe`) is `forbid(unsafe_code)`. The binary's
only unsafe code is the integer `fcntl(F_GETFD/F_SETFD)` wrapper in
`src/bootstrap.rs`.

## Exit status and output

- Stdout carries only the provider's bytes, as soon as they are read. It is
  written through an unbuffered duplicate of fd 1, so no flush at exit can
  block.
- If the provider exits, its status is the host's status, even when it fails
  late after delivering output. If a signal ends it, the status is 128+signal.
- Every host failure exits `125` with `host13: …` on stderr. Host failures
  are: usage, config, OBI, unknown exposure, spawn, input or output limit,
  input read error, timeout, broken output, pipes held open after the provider
  exits, and cancellation.

## Limits and authority

| | default | ceiling |
| --- | --- | --- |
| `maxInputBytes` | 75 497 473 | 75 497 473 |
| `maxOutputBytes` | 8 388 608 | 8 388 608 |
| `timeoutMs` (wall clock from spawn) | 10 000 | 30 000 |

- Provider stderr is forwarded up to 64 KiB. The rest is drained and discarded,
  then a truncation note is added.
- Each pump thread has one fixed buffer (64 KiB, or 8 KiB for stderr). At most
  64 KiB of provider stderr plus the note is ever queued.
- Only the trusted config can authorize a program, args, exposure name or
  operation identifier. Nothing is taken from the OBI, stdin, the environment,
  the cwd or `PATH`.
- If output exceeds its limit, exactly `maxOutputBytes` bytes are delivered,
  then the call fails.

## Transport behaviour

- Input, output, stderr reading and stderr forwarding each run in their own
  thread, supervised by a 10 ms poll loop. A provider can write before it
  reads, or stop reading, without deadlocking the host.
- Clean EOF on host stdin closes only the provider's stdin, and output keeps
  flowing. If the provider closes stdin or exits early, that is not a host
  failure; the provider's status decides.
- **A truncated input never reaches the provider as EOF.** This covers input
  over `maxInputBytes`, a host stdin read error, and cancellation. The input
  pump hands the provider's stdin to the supervisor. The supervisor kills and
  reaps the direct child, and only then closes the stdin. If an input failure
  is already reported when the provider finishes, the failure still wins.
- On timeout, a limit, broken stdout, a read error or cancellation, the direct
  child is killed (SIGKILL) and reaped.
- **Host streams nobody reads cannot keep the host alive.** Completion waits
  on the provider's own pipes, never on the host's fd 1 or fd 2:
  - Provider stderr gets at most 500 ms after EOF to reach fd 2.
  - The host's own diagnostic is written from a helper thread, which is
    abandoned after 500 ms.
  - A stuck stdout fails at the timeout.
  - Threads blocked on a peer are never joined, and the process exits.

## Cancellation

SIGINT, SIGTERM or SIGHUP sent to the host sets a flag. The supervisor sees it
within one poll. It then SIGKILLs and reaps the direct child before the
provider's stdin is closed, and exits `125` ("cancelled by signal"). A signal
during setup leads to the same exit, before any spawn. No signal is sent to a
process group. The direct child is the only process signalled.

## Remaining gaps (documented, not fixed)

- **EOF is not a commit signal.** If the host is killed with SIGKILL, crashes,
  or gets a signal before step 0, the provider is not stopped. Its stdin then
  closes, so it can see EOF after a prefix. If the caller closes host stdin
  before cancelling, that EOF is genuine and is forwarded. Any provider with
  side effects must require application-level completeness (a length or end
  marker) before it acts. Effects that are already committed are never
  undone.
- **Direct providers only.** Only the direct child is killed. Descendants are
  out of scope and can outlive the host. If they hold the pipes, the call
  fails at the timeout.
- Cancellation exits `125` and does not say which signal caused it. Exit
  codes are ambiguous when a provider exits 125 or `128+n`.
- Diagnostics are best effort. A host message is dropped if fd 2 stays
  blocked for 500 ms. On failure paths, the tail of provider stderr and the
  host message can interleave.
- Setup files are bounded in size and must be regular files. A stall on a
  network filesystem is not bounded, so the files are expected to be local.
- Umask, rlimits, the signal mask and ignored signal dispositions are
  inherited. Resource limits beyond bytes and time are not applied.
- Descriptor hygiene runs on macOS and Linux only. Other targets fail to
  compile.
- Recursive bootstrap is refused only when the program is this host's own
  file. A wrapper, a copy, or a `#!` script that starts the host is not
  detected. Program checks have a TOCTOU gap before `exec`. `argv[0]` is the
  canonical path.
- Embedding `pipe::run` in a persistent process is not supported as is:
  - pump threads are not joined, so an input pump blocked in `read` keeps
    `I` (and a dead child's stdin);
  - after `run` returns, a stuck forwarder can still write to `D`;
  - there is no process-group kill.
- POSIX only. Experiment code, not a public API.

## Tests

`tests/config.rs`, `tests/registry.rs` and `tests/pipe.rs` use only synthetic
data and local `/bin/sh` (builtins), `/bin/cat`, `/bin/sleep`, `/usr/bin/head`
and `/usr/bin/env` providers. `tests/cli.rs` runs the built binary with those
same providers. It covers SIGTERM/SIGINT cancellation, an inherited fd, FIFO
and directory setup files, and stdout/stderr pipes that nobody reads.

Every test that touches the filesystem first creates a fresh, uniquely named
path under `CARGO_TARGET_TMPDIR`. It removes only what it created.

From this directory:

```sh
cargo test --locked
```

Offline, this needs the SDK pin and the crates in `Cargo.lock` in the cargo
cache. `../README.md` has the commands that run applications through the built
binary.
