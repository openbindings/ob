# Host wiring trial: direct (A) versus reusable (B)

A small, isolated Rust 2024 experiment. One native implementation, *validate
one OBI document as `ob validate` does* (no `--kinds`, no examples), is served
by a thin CLI and a one-shot loopback HTTP host, in two designs:

- **A, direct**: each host wires the SDK itself.
- **B, reusable**: one small `Service` does that once. The hosts only translate.

Both designs take the same three things: the already-selected application OBI
(`app.obi.json`, compiled in, loaded and validated with the real SDK), a list
of available implementations, and an explicit `Config`. Both resolve the
requested operation through the SDK (`operation_identified_by`, so a key or an
alias works). Both reject a missing or unknown operation, an operation with
no implementation, an implementation for an unknown operation, and an OBI
that is not conformant. Neither has a way to select an application. The OBI
has no CLI or HTTP syntax in it.

The OBI's logical input (`schemas/Document`) is one JSON string: the
document's bytes in canonical standard Base64 (`contentEncoding: base64`).
The bytes are arbitrary, so malformed or non-UTF-8 documents can be stated
and are judged, not refused. Under the spec's §5 a value need not travel as
JSON text, and none of the trial's carriers uses Base64 or JSON text for it.
Native callers pass a `&[u8]`, the CLI reads a file or standard input, and
HTTP takes the request body as an octet stream. Each reaches the operation
as the raw bytes.

Dependencies: `openbindings` at the same git pin as ob 8fbbb86 (SDK
`66da8938`), and `serde_json`. Nothing else, including in dev.

`../../apps` uses the native implementation, rendering and fixtures here.
Source comments that cite "reference `src/…`" or "reference `tests/…`" mean
files in the ob repository at 8fbbb86.

## Layout and labels

Every file starts with its label, so you can count lines by role.

| Label | Files | Role |
|---|---|---|
| `[NATIVE]` | `src/native.rs` | The operation: bytes + `DocumentLimits` → `Validation`. No paths, formatting or exit codes. |
| `[SHARED]` | `src/shared/{mod,config,render,cli,http}.rs`, `app.obi.json` | Host policy and plumbing that both designs reuse unchanged. |
| `[DIRECT]` | `src/a/{mod,cli,http}.rs`, `src/bin/trial-a.rs` | Design A. |
| `[REUSABLE]` | `src/b/{mod,service,cli,http}.rs`, `src/bin/trial-b.rs` | Design B. |
| `[CHECK]` | `src/differential.rs`, `src/bin/differential.rs` | Differential check against a real `ob`. |

To count the incremental lines and the repeated decisions, from this
directory:

```sh
wc -l src/a/*.rs src/bin/trial-a.rs                 # design A
wc -l src/b/*.rs src/bin/trial-b.rs                 # design B
wc -l src/native.rs src/shared/*.rs                 # common to both
grep -n 'DECISION' src/a/*.rs                       # decisions A writes out per host
```

### Repeated decisions

Design A writes these three decisions out once in each host
(`src/a/cli.rs`, `src/a/http.rs`), each marked `DECISION n`:

1. The application OBI must be conformant (`ERR_OBI_INVALID`).
2. Each implementation must name an operation the OBI identifies, and no
   operation may have two implementations (`ERR_IMPLEMENTATION_UNKNOWN`,
   `ERR_IMPLEMENTATION_DUPLICATE`).
3. The request must name an operation (`ERR_OPERATION_MISSING`) that the OBI
   identifies (`ERR_OPERATION_NOT_FOUND`) and that has an implementation
   (`ERR_OPERATION_UNIMPLEMENTED`).

The message strings are repeated too. The tests check that A and B produce
the same bytes. Design B writes each decision once, in `src/b/service.rs`.
Its only extra decision is `b/http.rs::status`, which maps service codes to
HTTP statuses. Design A writes those statuses inline.

### Where conversions happen

- SDK → native: once, in `native::validate`. It sorts findings into document
  order, groups them into ob's runs, and converts byte columns to character
  columns. The SDK's `Conformance` and `Evidence` stay as they are. Each run
  keeps every SDK finding it groups (`Diagnostic::parts`: rule, message,
  keyword, details), so grouping drops no machine-usable evidence. Composing
  ob's sentences from those parts is terminal rendering and is not done here.
- Native → text (CLI) or native → `serde_json::Value` (HTTP): once, at the host
  edge, in `shared/render.rs`, read directly from the native structs.
- `Value` → bytes: once, when the HTTP response is written. There is no
  intermediate JSON text round trip. Request bodies reach the operation as raw
  bytes. Only the tests and the differential check parse JSON text.

### What changes for another operation or supplier

- **Another supplier of the same operation** (a different function with the
  same signature): pass a different `Implementation` list. Neither design
  changes.
- **Another operation with the same input and output shape**: add it to
  `app.obi.json` and write its function. Neither design changes.
- **Another operation with a different output**: `Implementation::run` and
  `render` are typed to `Validation`. Both need a sum type or a generic. That
  change goes in `[NATIVE]`/`[SHARED]` and is the same for A and B. A also
  has the matching edits in each host's `DECISION 3` path; B has them only in
  `service.rs`.
- **Another host** (for example stdio): A copies decisions 1–3 a third time.
  B adds only an adapter, like `b/cli.rs`.

## Host policy (shared, explicit in `Config`)

- **Document limits**: by default, ob's own (its `src/document_limits.rs`):
  72 MiB, 3,000,000 nodes and the SDK's 10,000 levels. Hosts read at most
  limit + 1 bytes, as ob does, so the SDK reports `byte-limit`. Findings
  retention uses the SDK default, as ob does. `DocumentLimits::custom` sets
  low limits for tests.
- **CLI**: `trial-a|trial-b <operation> <document|->`. The output follows ob's
  line shapes. Exit codes follow ob: 0 conformant, 1 non-conformant,
  4 undetermined, 3 unsupported version, 2 for any host failure.
- **HTTP**: `POST /operations/<name>`, with the document's raw bytes as the
  body (an octet stream; `Content-Type` is not read) and `Content-Length`
  required. The response is JSON shaped like an `ob validate -F json` entry,
  without `document`, and with `parts` on a grouped finding. The host binds only a
  loopback address with port 0, accepts exactly one connection, and enforces
  the accept timeout, I/O timeout, head limit and body limit (document limit
  + 1). There is no keep-alive, chunked encoding or TLS. Status codes:
  200 outcome, 400 missing operation or malformed request, 404 unknown
  operation or route, 405 not POST, 408 timeout, 411 no length, 413 body too
  large, 431 head too large, 501 unimplemented operation or transfer-encoding,
  503 cancelled.
- **Cancellation**: a shared token (`shared::http::Cancel`). It is checked
  while waiting to accept, between reads, and before the operation runs.
  The SDK validation call itself cannot be interrupted. The CLI has no
  cancellation beyond process signals.

## Tests

All tests are under `tests/`, and `cargo test` finds them:

- `native.rs`: the native implementation, directly and through `Service`.
  Covers valid, malformed (syntax and duplicate member), nonconformant,
  unsupported version, each admission limit with low custom limits, ob's
  default depth, and diagnostic locations (document order, line and column
  checked against the bytes, character versus byte columns). Also run
  grouping as ob does it, with each grouped finding kept in `parts`,
  non-UTF-8 bytes, the logical Base64 input schema, the JSON value against
  the output schema's declared and required members, and every service
  refusal.
- `cli.rs`: both CLIs as real subprocesses with default limits, checking
  that A and B match exactly and that each matches the native outcome. Also
  stdin (including non-UTF-8 bytes), every refusal, setup refusals, and low
  custom limits in process.
- `http.rs`: both HTTP hosts on an ephemeral 127.0.0.1 port with a real
  client. Covers parity with the native outcome and between designs (including
  a non-UTF-8 octet-stream body), alias
  and percent-encoded names, every refusal, body and limit bounds, setup
  refusals, the loopback-only bind, accept timeout, I/O timeout, and
  cancellation (while accepting, while reading, and before serving).
- `differential.rs`: the `ob` baseline check (ignored by default) and a
  check of its case list.

The tests use no live services and listen only on loopback ephemeral ports.

## Run

From this directory:

```sh
cargo test --locked   # add --offline once the SDK pin and crates are cached
```

Differential check against an `ob` you build (OB_BASELINE is its path):

```sh
cargo build --locked --bins
OB_BASELINE=/path/to/ob ./target/debug/differential
# or, as a test:
OB_BASELINE=/path/to/ob cargo test --locked --test differential -- --ignored --nocapture
```

The check runs `ob validate <doc>` and `ob validate -F json <doc>` in
`tests/fixtures`, along with both trial CLIs. Cases: every fixture,
`app.obi.json`, a missing file, empty stdin, and a document one level past
the default depth on stdin. It compares:

- exit statuses
- the result line
- each finding line up to its message (`name:line:column: RULES:`)
- the structured findings: `specification`, `conclusion`, `rules`,
  `findingsTruncated`, and each finding's `rule`/`status`/`code`/`location`
- error codes for documents that were not checked

Message wording is reported as `note:` lines, not as mismatches. It exits
0 when there is no mismatch, 1 when there is one, and 2 if the check cannot
run. ob's `OB_CONFIG_DIR` is pointed at an unused path under this crate's
`target/`.

Manual use:

```sh
cargo run --bin trial-a -- validateDocument tests/fixtures/nonconformant.obi.json
cargo run --bin trial-b -- validate - < tests/fixtures/valid.obi.json
```

## Limits and known differences from ob

- Messages are the SDK's. ob rewrites most of them in the document's terms
  (its `src/findings.rs`). Hints, did-you-mean suggestions, the
  external-schema warning and the kind-data warning are not produced. JSON
  findings carry no `suggestion` or `operation`.
- Grouping into runs follows ob's test but compares SDK messages, and it
  ignores hint equality. Where ob's rewritten messages coincide but the
  SDK's differ, or the reverse, the counts can differ. The differential check
  would show this as a mismatch.
- For a run, ob writes one sentence. For a required run that is "needs the
  fields a and b". The trial keeps the first SDK message as `message` and
  every SDK finding in `parts`. In JSON, `parts` appears only on a finding
  that groups several, and each part's `details` is the SDK's serialized
  `ValueProblemDetails` (for example `{"kind":"required","member":"source"}`).
  ob's entry has no `parts`. The differential check does not compare it.
- Control characters in names, messages and pointers are not escaped for
  display. Columns over invalid UTF-8 are counted on a lossy decoding.
- An unsupported version's sentence says "this host", not "this ob". JSON
  lists `observations` only when there are some.
- The HTTP hosts are library functions that the tests drive. No HTTP binary
  is provided.
- This is an experiment, not a production API or a packaging decision.
