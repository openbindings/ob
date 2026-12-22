# Refund host-wiring trial

A small, isolated experiment comparing two ways of hosting one native Rust
implementation behind an OpenBindings 0.2 OBI (`refund.obi.json`), using the
pinned SDK (`openbindings`, rev `66da8938`) and nothing else beyond `std` and
`serde_json`:

- **A, direct**: a thin CLI and a one-shot loopback HTTP host each wire the
  SDK themselves (`src/direct.rs`).
- **B, reusable**: the smallest reusable layer over the same SDK calls
  (`src/reusable.rs`). CLI and HTTP are adapters over one `call`.

Both designs take an already-selected OBI, the available implementation and an
explicit config. Neither has a mechanism for selecting an application. Both
validate the OBI (`validate_document` → `conformant()`), check the declared
`refundApproval` dependency, resolve names with
`ConformantDocument::operation_identified_by` (keys and aliases), and refuse
missing, unknown and unimplemented operations and invalid OBIs with the same
problem codes.

The application is an unrelated merchant `refundOrder` with a replaceable
`refundApproval` dependency (`approveRefund`) and one simulated payment
provider (a ledger file; no money moves). `../../apps` runs the same native
implementation behind the generic pipe host.

## Layout and labels (for counting)

| Label | Files | Role |
| --- | --- | --- |
| `[native]` | `src/native.rs` | Refund implementation, callable in process; idempotency keys; simulated provider |
| `[supplier]` | `src/approval.rs` | Local approver, loopback remote approver client, simulated remote approval service |
| `[conversions]` | `src/convert.rs` | Every JSON ↔ native conversion (C1–C9) |
| `[shared]` | `src/plumbing.rs` | Config, supplier construction, loopback HTTP host/client, CLI input, status/exit tables |
| `[direct]` | `src/direct.rs`, `src/bin/refund-direct.rs` | Design A |
| `[reusable]` | `src/reusable.rs`, `src/bin/refund-reusable.rs` | Design B (`refund_host` is its only refund-specific part) |

Count lines and decisions (run from this directory):

```sh
wc -l src/direct.rs src/bin/refund-direct.rs
wc -l src/reusable.rs src/bin/refund-reusable.rs
wc -l src/plumbing.rs src/convert.rs src/native.rs src/approval.rs
grep -n '// A-[0-9]' src/direct.rs
grep -n '// B-[0-9]' src/reusable.rs
grep -n '^/// C[0-9]' src/convert.rs
```

### Decisions

| Decision | A (direct) | B (reusable) |
| --- | --- | --- |
| 1 conformant OBI only | CLI + HTTP | once, in `OperationHost::new` |
| 2 approval dependency declared | CLI + HTTP | once (`consumes` list) |
| 3 operation name required | CLI + HTTP | once, in `call` |
| 4 SDK resolves key or alias | CLI + HTTP | once |
| 5 dispatch by key; unserved → unimplemented | CLI + HTTP (`match`) | once (map by key) |
| 6 caller from trusted host state | CLI + HTTP | once |
| 7 bounded input, SDK parser admission | CLI + HTTP | once |
| 8 per-call deadline | CLI + HTTP | once |

A carries each decision twice (tagged `A-n` and `A-n (repeated)`); B carries
each once (tagged `B-n`). Shared plumbing and conversions are identical for
both.

### Changes for another operation or supplier

- **Another operation** (e.g. a `getRefund`): both need an OBI entry, a native
  method and its C-conversions. A also needs a new `match` arm in `cli_call`
  and in `http_call`. B needs one more `(key, Implementation)` entry in
  `refund_host`.
- **Another approval supplier**: implement `native::Approver`, then add one
  `ApprovalChoice` arm in `plumbing.rs` and its config reading in `convert.rs`
  (C9). Neither design changes. The local → remote swap in the tests is a
  config change only. The policy (`ApprovalPolicy`) and the contract
  (`approveRefund` in the OBI) stay the same.

### Where conversions occur

Each conversion runs once, at a transport edge. In-process callers use the native
types and never see JSON. Untrusted text is admitted once by the SDK's
`JsonValue::parse_with_limits` and then read field by field. Output is encoded
once from native values with `serde_json`. No value is serialized and then
re-parsed in between.

| | Conversion | Used by |
| --- | --- | --- |
| C1 | bytes → `JsonValue` (SDK, limits, duplicate members refused) | both designs, approval client/server, config |
| C2 | `JsonValue` → `RefundRequest` (closed object) | both designs |
| C3/C4 | `Refunded` / `Problem` → bytes | both designs, CLI and HTTP alike |
| C5/C8 | `ApprovalRequest` → bytes, bytes → `ApprovalDecision` | remote approver client |
| C6/C7 | bytes → `ApprovalRequest`, `ApprovalDecision` → bytes | simulated approval service |
| C9 | config `JsonValue` → `HostConfig` | both CLIs, tests |

## Trust and policy

- The caller comes from host state only: a token (HTTP `Authorization: Bearer`,
  CLI `REFUND_CALLER_TOKEN`) looked up in the config's `callers`. The recipient
  comes from the configured order. A body naming `recipient` or `callerId` is
  refused as `invalid-input`.
- The approval credential lives in its own file, named by the config. Only
  `RemoteApprover` reads it. The merchant implementation sees `dyn Approver`.
  Approval policy data belongs to the supplier.
- Each attempt sends one approval request. There is no host retry, no replay,
  and no fallback from remote to local. A lost or refused approval response
  gives `approval-unavailable` with no effect.
- Cancellation (an explicit flag, or the configured `deadlineMs`) is checked
  before reserving the key and again after approval, immediately before the
  provider call. A decision that arrives after cancellation is not acted on.
- Losing the client is not cancellation. An HTTP peer that disconnects, or a
  CLI parent that discards stdout, does not stop the call. It runs to its
  outcome, and a retry with the same key gets that outcome. Only the flag or
  the deadline cancels.
- For the remote supplier, the request timeout is the smaller of the time left
  before the deadline and `ioTimeoutMs`. A timeout bounded by the deadline is
  `cancelled`. A supplier that closes without answering, refuses the
  credential or times out within `ioTimeoutMs` gives `approval-unavailable`.
  Both release the key with no effect.
- `OperationHost::new` resolves each implementation's name (key or alias)
  with the SDK. A name that matches no declared operation, or a second
  implementation for the same operation (by key or alias), is a setup
  `host-failure`. Nothing is overridden. At request time, an undeclared name is
  `unknown-operation` and a declared but unserved one is
  `unimplemented-operation`.

## Duplicate guarantee: what is demonstrated

For one `stateDir` on one local filesystem, an idempotency key gets an
exclusive reservation file (`create_new`). Only its holder can call the
provider. This holds across threads in one HTTP host and across concurrent CLI
processes. The file is named by the key's lowercase hex, so keys that differ
only in case (`Kx`, `kx`) stay distinct on case-insensitive filesystems.

The fingerprint stored with the key covers the order, the amount, the caller
id and the configured recipient. Each part is hex-encoded and joined with `:`,
so the parts cannot collide, and the fingerprint holds no caller token and no
line break. Order recipients must be safe tokens (1–64 of `A-Z a-z 0-9 - _`).
Otherwise `RefundService::new` (and so host start) fails, because recipients
are written to the ledger and the key records.

The tests check every case below except the last, which holds by
construction:

- concurrent attempts with one key make exactly one provider effect, and the
  others get `in-progress` or a `duplicate: true` result with the same refund id;
- retrying after a lost response returns the original result as a duplicate;
- a changed repeat (same key, different order or amount), another authorised
  caller, or a changed configured recipient gets `idempotency-conflict`. This
  holds even with the same order and amount, and the conflict reveals no
  refund id or recipient from the earlier call;
- rejection, unavailability or cancellation releases the key before any
  effect, so a later caller attempt with that key runs afresh;
- a provider write failure gives `effect-unknown` and keeps the key held. Once
  the provider works again, retries still get `in-progress`. Nothing is replayed
  and no second effect is made;
- a failed record write after the effect also keeps the key held (not tested).

The trial does not demonstrate crash recovery of a held key. A held key has no
release path except an operator removing the record. It also does not
demonstrate coordination across machines or filesystems, or provider-side
idempotency.

Idempotency is not a business control. It stops one key from making two
effects. It does not stop two different keys from refunding the same order
twice, cap the total refunded per order against `capturedCents`, rate-limit
callers, or require a second approver. Those would be merchant policy (or the
approval supplier's) and are out of scope.

## Error parity

`plumbing::http_status` and `plumbing::exit_code` map every problem code. The
test harness asserts that every response matches them.

| Code | HTTP | Exit |
| --- | --- | --- |
| success | 200 | 0 |
| `missing-operation`, `invalid-input` | 400 | 2 / 1 |
| `unauthorized` | 401 | 3 |
| `unknown-operation`, `not-found` | 404 | 2 |
| `in-progress`, `idempotency-conflict` | 409 | 1 |
| `request-too-large` | 413 | 2 |
| `unknown-order`, `approval-rejected` | 422 | 1 |
| `unimplemented-operation` | 501 | 2 |
| `approval-unavailable` | 502 | 1 |
| `cancelled` | 503 | 1 |
| `invalid-obi`, `missing-dependency`, `host-failure` | host does not start / 500 | 2 |
| `effect-unknown` | 500 | 1 |

## Run

From this directory:

```sh
cargo test --locked        # add --offline once the SDK pin and crates are cached
cargo test --locked -- --test-threads=1   # if loopback ports or process limits are tight
```

Manual CLI run against the local-approval example config (state is written
under `target/example-state-v2`):

```sh
cargo build --locked
REFUND_CALLER_TOKEN=tok-clerk target/debug/refund-direct   refund.obi.json examples/host.local.json refundOrder < examples/refund.json
REFUND_CALLER_TOKEN=tok-clerk target/debug/refund-reusable refund.obi.json examples/host.local.json example.merchant.refundOrder < examples/refund.json
```

The second command repeats the same key, so it returns `"duplicate": true`.
The HTTP hosts run only inside the tests (`direct::serve_http`,
`OperationHost::serve_http`).

## What the tests exercise

`tests/trial.rs` runs each scenario for both designs (A and B), both
transports (a real CLI subprocess with a cleared environment, and HTTP on
127.0.0.1), and, where relevant, both approval suppliers. The local supplier
is in process. The remote one is a simulated approval service on an ephemeral
loopback port, started by the test.

- success, lost response and retry, changed repeat
- the same key from another authorised caller, or after the configured
  recipient changed, conflicts without earlier details
- a provider write failure gives `effect-unknown`, and retries after recovery
  stay `in-progress` with no effect
- approval rejection
- unauthorised and unknown callers, which never reach approval
- a body choosing the recipient or caller, plus malformed, duplicate-member
  and non-integer input
- missing, unknown and unimplemented operations, and alias resolution
- invalid, non-conformant and unsupported-version OBIs and a missing
  dependency, through both CLIs and both HTTP constructors
- concurrent attempts with one key
- cancellation before the effect: an elapsed deadline, a remote approval that
  outlasts the deadline, and an in-process approver that cancels after
  approving
- a lost approval response and a wrong approval credential (remote only)
- oversized CLI and HTTP input, an idle HTTP peer timing out, and
  loopback-only addresses
- in-process calls to the native implementation and to design B
- design B refusing duplicate (key + key, alias + key) and unknown
  implementations at setup, and an alias-named implementation serving
  requests by key
- keys differing only in case staying distinct, and unsafe recipients being
  refused

Each test's state lives in its own newly created directory under
`std::env::temp_dir()` (`refund-trial-<pid>-<time>-<n>-<label>`). The test
removes that directory when it finishes. It never reuses, clears or removes a
path it did not create. Nothing is written under `target/` by the tests.

## Limits

- Single merchant, single trusted store: one config, one `stateDir` on one
  local filesystem, one simulated provider ledger. Nothing is multi-tenant or
  distributed.
- Bytes versus typed calls: CLI stdin and HTTP bodies are bytes, bounded at
  the same `max_request_bytes` (16 KiB) and admitted once by the SDK parser.
  `OperationHost::call` also takes bytes. In-process callers of
  `RefundService::refund_order` pass typed `Caller`/`RefundRequest` values.
  They skip byte limits and JSON admission, but get the same validation and
  idempotency.

- The trial does not evaluate input or output against the OBI's schemas. The
  SDK requires an explicit `SchemaEvaluator` (the optional
  `openbindings-json-schema-evaluator`), which was left out to keep
  dependencies minimal. Instead, C2 and `RefundService` enforce the same shape
  as the declared `refundOrder` input.
- The OBI declares no sources or bindings. The host supplies the realizations,
  so no binding selection or `openbindings-invocation` is used.
- HTTP is a minimal HTTP/1.1 subset: one request per connection,
  `Content-Length` only (`Transfer-Encoding` is refused), 8 KiB head, 16 KiB
  body and response, and a 1–2 s whole-request read timeout. Hosts bind only
  `127.0.0.1:0`, serve only loopback peers, accept a bounded number of
  connections, and stop when their handle is dropped. The client refuses
  non-loopback addresses.
- CLI stdin is read up to the size limit, with no read timeout; the parent
  process controls it.
- Tokens and the approval credential are plain test fixtures. There is no
  production authentication, TLS or secret storage.
- These are not production APIs, and they make no packaging decisions.
