# Validation and refund suppliers (`apps13`)

An experiment. Two small supplier binaries run behind the generic host in
`../host`: `host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE`. The tests in
`tests/` drive that host as a separately built binary; this crate does not
link it. It makes no public syntax or protocol decisions, and it changes
nothing in `ob`, the SDK, the host or `../reference/`.

The native implementations are path dependencies (`../reference/validate`,
`../reference/refund`), called "the reference" below. Each pins SDK
`66da8938`. The only other dependency is `serde_json`.

## Suppliers

Neither binary reads an OBI, an operation name or the environment, and
neither selects or re-routes anything. Each entry in the host's trusted config
picks one binary and its fixed `args`.

| Binary | Args (from trusted config) | stdin | stdout / exit |
|---|---|---|---|
| `validate13` | `text` or `json` | raw document bytes, read up to ob's limit + 1 | `text`: ob's lines, named `<stdin>`. `json`: one `ob validate -F json` entry without `document`, plus `\n`. Exit 0/1/4 conformant/non-conformant/undetermined, 3 unsupported version (its error line goes to stderr), 2 supplier failure |
| `refund13` | absolute provider-config path, absolute caller-token-file path | `refundOrder` request JSON | result or problem JSON plus `\n`. Exit codes follow the reference table (0, 1, 2, 3). Diagnostic `refund13: <code>` on stderr |

- **Validation** calls `ob_host_trial::native::validate` with
  `DocumentLimits::ob_default()` and `shared::render`. Malformed, empty,
  too-deep and non-UTF-8 bytes are judged, not refused.
- **Refund** calls `refund_trial::native::RefundService::refund_order` with
  the reference config format (`HostConfig`), policy, approval suppliers and
  idempotency store, all unchanged.
  - The caller is the token in the file the trusted host config names. It
    never comes from the body or the environment, and a body naming
    `recipient`, `callerId` or a token is refused.
  - Approval is local, or remote on an explicit loopback address with a
    credential read from a file.
  - Tokens and credentials are opaque synthetic strings in local files.

## Tests

Build the host first (see `../README.md`). Then, from this directory:

```sh
export HOST13="$(cd ../host && pwd)/target/debug/host13"
cargo test --locked -- --test-threads=1
OB_BASELINE=/abs/path/to/ob \
  cargo test --locked --test validation -- --ignored --nocapture   # ob 8fbbb86 baseline
```

Every test that drives the host **fails** if `HOST13` is unset or not
absolute. The ob-baseline test is `#[ignore]`d, and when it is run it fails if
`OB_BASELINE` is unset. The tests start the host with a cleared environment.
Each fixture lives in its own newly created directory under
`std::env::temp_dir()` (`apps13-<pid>-<nanos>-<n>-<label>`), and only that
directory is removed. The tests make no network use except the reference's
simulated approval service on `127.0.0.1:0`.

`tests/validation.rs`:

- **The 12 reference controls.** These come from
  `ob_host_trial::differential::cases`: the 8 fixtures, `app.obi.json`, a
  missing file, empty stdin and a too-deep stdin document. 11 run through
  the host. The **missing file** is command-only: the pipe contract carries
  bytes, not a path, so the test omits it and asserts that it is the only
  omission.
  - Native test: each of the 11, plus an extra non-UTF-8 input, runs through
    the host in both framings. Exit status and stdout must equal the native
    implementation's exactly.
  - ob test: compares against ob on the same bytes on stdin, so both sides
    use the name `<stdin>`. It applies the reference differential's criteria:
    exit statuses, the result line, finding heads, `specification`,
    `conclusion`, `rules`, `findingsTruncated`, the projected findings and
    not-checked error codes. Each control also runs exactly as the reference
    runs it (by path). Differences between ob-by-path and ob-on-stdin beyond
    the name are notes. For the missing file, ob's exit status and error code
    are recorded.
  - Message wording differences are reported as `note:` lines and are not
    failures.
  - Evidence (every output from ob, host and native, plus mismatches and
    notes) is kept in `$CARGO_TARGET_TMPDIR/ac13-evidence-*/report.json`.
    The test prints the path.
- **Rebinding.** The same exposure is rebound from text to json, then
  renamed, by rewriting only the trusted config.
- **Exposure.** Only an exposure in the config dispatches. Operation keys,
  aliases, near-miss names, empty `entries` and a non-conformant OBI
  dispatch nothing.
- **Limits.** `maxOutputBytes` and `maxInputBytes` both cause a nonzero
  exit, and no more than `maxOutputBytes` bytes reach stdout. Configs at the
  ceilings give the native output.

`tests/refund.rs` (effect counts come from the simulated ledger, and
approvals from the simulated service's counters):

- **Local → remote swap.** One exposure (by key in one config, by alias in
  the other) works with either supplier: same output shape, same denial.
- **Lost response.** A retry returns `duplicate: true` with the same id. It
  makes no second effect and no second approval, even after rebinding to the
  local supplier. A changed repeat conflicts and discloses nothing.
- **Denials.**
  - Unauthorized and unknown callers are refused (exit 3) and never reach
    approval.
  - Bodies that choose the recipient, caller or a token are refused, as are
    malformed, duplicate-member and non-integer bodies.
  - Unknown orders are refused, operation names used as exposures are
    refused, and rejection makes no effect.
- **No fallback, no retry.** An unreachable supplier, a lost approval
  response (one request per attempt) and a refused credential each give
  `approval-unavailable`, with no effect.
- **Unavailable or misconfigured provider.** The configs are: missing,
  relative or self program, unknown mode or field, unknown operation, out of
  range `timeoutMs`, duplicate exposure, duplicate canonical operation, a
  bad sibling entry, and a non-conformant OBI. With each one the provider is
  never dispatched: nonzero exit, empty stdout, no effect, and the key is not
  taken.
- **Cancellation before the effect.**
  - An elapsed deadline cancels before the key is taken.
  - An approval that outlasts the deadline is cancelled and its late
    decision is not used. The key is released.
  - When the host's `timeoutMs` stops the supplier while approval is
    pending, no effect follows, even after the delayed decision arrives.
- **Caller and binding rebind.** Rewriting the trusted config to a different
  caller-token file changes the caller: the same key now conflicts. Renaming
  the exposure removes the old one.
- **No credential in any body.** Every host stdout and stderr is checked for
  every token and credential, and so is every state file after the swap,
  lost-response, unavailable and rebind tests.
- **Over-limit input.** A complete request padded past `maxInputBytes`
  fails and makes no effect.

`tests/extra.rs`:

- **Concurrent calls.** Eight host processes with one idempotency key make
  one effect. Each gets the refund or `in-progress`.
- **What a provider sees.** A `/bin/sh` probe gets the configured args only,
  not the exposure, operation, file paths or a variable set in the host's
  environment.

## Gaps and known limits

- **Few assumptions about the host.** Tests assert nonzero exits, empty
  stdout on refusal, and no more than `maxOutputBytes` bytes delivered. They
  do not assert the host's exit status `125` or its message wording.
  - The host forwards supplier stderr on a best-effort basis. In text mode,
    the unsupported-version error code is therefore only a note. The code
    itself is compared through the json framing.
  - The over-limit input test relies on the host never letting a valid
    prefix reach an effect. A host that forwarded up to the limit and then
    closed stdin would fail that test, and that failure would be a real
    hazard.
- **A killed supplier leaves its key held.** When the host's timeout stops
  `refund13` after it reserved the key, nothing can release it (a reference
  limit: no crash recovery). Retries get `in-progress`. The test asserts
  this: no effect and no replay. Recovery would need an operator.
- **The supplier cannot see the OBI.** `refund13` cannot check that the
  host's OBI declares the `refundApproval` → `approveRefund` dependency, as
  the reference hosts do. A generic host accepts any declared operation for
  an entry. A trusted config that binds `refund13` to `approveRefund` would
  dispatch, and this crate cannot detect it. That misbinding is the trusted
  config's responsibility.
- **No schema evaluation.** Request and response shapes are enforced by the
  reference conversions, not by the OBI's schemas (the reference made the
  same choice).
- **Validation output differs from ob.** It is the reference's: SDK messages
  (ob rewords most of them), no hints, and `parts` on grouped findings. See
  `../reference/validate/README.md`.
- **Environment clearing is probed with one variable.** Neither supplier
  reads its environment, so `tests/extra.rs` uses a separate probe.
  `../host/tests/pipe.rs` tests the clearing itself.
- **Cancellation is cooperative or by process stop.** It comes from the
  reference `deadlineMs`, or from the host stopping the process. The
  suppliers install no signal handling.
- **Synthetic and local only.** One merchant, one state directory, and a
  simulated ledger and approval service on loopback.
