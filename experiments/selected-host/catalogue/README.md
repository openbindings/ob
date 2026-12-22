# Library catalogue (synthetic, local)

An application unrelated to `../apps`, run through the same `../host` binary. From this directory, after building the host (see `../README.md`):

```sh
python3 -I run.py "$(cd ../host && pwd)/target/debug/host13"
```

It uses only the standard library and no network, and removes its temporary configs on exit. It exits 0 only if every check passes.

## Layout
- `obi/catalogue-v1.obi.json`: OBI 0.2.0 with `catalogue.search` (alias `lib.catalogue.search`). Input is `SearchRequest`. Each output value is one of `Hit`, `End` or `Problem`.
- `obi/catalogue-v2.obi.json`: v1 plus `catalogue.availability`. This operation has a different shape: `{id}` goes in and exactly one `Availability` or `Problem` comes out.
- `providers/catalogue_provider.py`: the main-branch supplier. It rescans `fixtures/holdings.jsonl` for each request, so hits stream out as they are found.
- `providers/union_catalogue.py`: a second, independent `search` supplier. It uses `fixtures/union.json` (two branches) and returns results oldest first.
- `fixtures/holdings-damaged.jsonl`: record 3 is truncated. The provider writes 2 hits, then exits with status 4.

Framing is application-defined: one JSON request per input line and one JSON value per output line, flushed after each. The source kind `catalogue13.ndjson-pipe@1` is a private label. This is not a proposed public protocol.

## Changes per scenario (host unchanged throughout)
| Scenario | OBI | Trusted config | Provider |
| --- | --- | --- | --- |
| New operation | v1 → v2 (+1 operation, +2 schemas, +1 binding) | +1 entry `availability` | +1 handler (~8 lines) in the existing provider |
| Rebind search | none (bytes are checked to be unchanged) | `args` of the `search` entry point to `union_catalogue.py` | a new ~70-line supplier |
| Opt-in | v2 | the entry is left out, so `availability` is refused | none |

Conversion cost: providers need only stdin/stdout NDJSON with a flush per value and no environment. Caller input bytes and the exposure name stay the same across suppliers.

## Notes and limits
- Providers refuse to start if `CATALOGUE_TOKEN` is visible (exit 5). The driver puts this token in the host's environment, so a successful run shows the environment was cleared.
- The driver's schema check covers only the keywords these OBIs use. It is not a JSON Schema implementation.
- The driver treats the host as a black box and checks less than `../host/README.md` states:
  - the host exits nonzero (not specifically `125`) when a limit or timeout is exceeded;
  - output over a limit is truncated at the limit or before it;
  - the timeout covers a session that stays idle with its input open.
- Not covered here: flooding stderr (`../host/tests/pipe.rs` tests it), and recursive bootstrap beyond the host path or a symlink to it.
