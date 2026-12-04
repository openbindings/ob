# CLI journeys

Each journey starts a new `ob` workspace, imports a hand-written service description, and checks what a caller can do with the resulting OBI. The test runs the executable as a child process. A loopback listener records each request before answering it. Each command must exit as expected, and each listener must receive exactly its scripted traffic, including zero requests on a refusal before sending.

The OpenAPI lane covers 3.0.0 through 3.0.4 and 3.1.0 through 3.1.2. It tries 3.2.0 and 3.2.1 against the installed kind registry. This build explains that it has no 3.2 kind. The same test imports and calls both editions when that kind is present. Six small examples reproduce generator conventions from FastAPI, springdoc, NestJS, Swashbuckle, Huma and drf-spectacular. All descriptions were written for this suite. The large JSON and high-node-count YAML exist only while their journeys run.

The adoption loop still runs for discovery. Live publisher availability, changes in generators, the variety of an actual corpus, and whether a person finds a command unaided need independent journeys. These checks preserve particular outcomes the loop found. Their request count is a count at local listeners, including description retrievals and redirect hops.

## Run

From the repository root, on a host that permits loopback sockets, run the native CI step.

```sh
cargo test --locked --test journeys -- --ignored --skip known_failure_ --test-threads=4 --nocapture
```

The output lists the checked method and path at each numbered origin for each journey. The recorder compares the complete request target, including its encoded query. The printed summary drops the query. The limit of four test threads keeps the large inputs from competing with every other journey at once. On macOS the warm debug run checks 183 requests across 42 journeys in about 21 seconds. CI runs this one integration target on Linux, macOS and Windows. Unix also runs the repository's Python pseudo-terminal driver for the human prompts. All three hosts exercise the unattended caller.

For an adoption-round replay, set `OB_JOURNEYS_BIN` to the executable to test. Relative paths resolve from the launch directory before the child changes directory. For example, after building a release binary with Cargo's default target directory, run the following on Unix.

```sh
OB_JOURNEYS_BIN=target/release/ob cargo test --locked --test journeys -- --ignored --skip known_failure_ --test-threads=4 --nocapture
```

In PowerShell, set `$env:OB_JOURNEYS_BIN = (Resolve-Path 'target/release/ob.exe').Path` and run the CI command. Each child gets its own journey's temporary working directory and `OB_CONFIG_DIR`. That selects the file credential store. A loopback recorder also stands in for environment proxies. A proxied request to a local service will have the wrong request target or reach the wrong recorder.

## Extend the suite

For another generator shape, add a case under `frameworks/` and register it in `frameworks.rs`. Supply the description, operation, CLI input, expected HTTP method and target, media headers and body, and the service's reply. Write the wire example independently of the description. The springdoc case shows a path parameter and a wildcard response. The Swashbuckle case checks the full Accept list and a response sent as `text/json`.

For a multi-step task, use `Journey::new(name, origin_count)`. It creates the OBI with `ob init`. Write files with `file`, run commands with `run`, or give a non-seekable stdin stream with `input`. Register synthetic secret values with `protect` before providing them. Every subsequent command checks stdout, stderr and the OBIs for those values. Register each expected exchange on its receiving server **before** running the command. This step calls a pulled operation named `wash` with no response content.

```rust
host.expect(Wire::new("GET", "/wash", "*/*"), Reply::new(204, ""));
assert!(call(&journey, "wash", &[], 0).out.is_empty());
```

Use `Report::json` for `-F json` reports, exact output for stable values, and `says` for meaningful diagnostic fragments. Finish with `journey.finish()`. Use `#[ignore = "requires a loopback socket ..."]` on the test. To run one lane, put its module or test name before Cargo's `--` and pass `--ignored --nocapture`.

For a new kind family, register a sibling module in `tests/journeys.rs`. Its descriptions, commands, services and assertions belong together there. HTTP services can use the existing recorder. For another transport, implement `runner::LocalService` and pass the service instances to `Journey::with_services`. Its `verify` method consumes the current step's expectations, rejects missing or extra calls, and returns checked request descriptions safe to print. Its `shutdown` drains and joins any listener before the last check. It can provide a local `proxy_trap` for any HTTP part of its journey. The process runner owns the isolation, exit checks, output capture, per-command deadline and reporting for every family.

## Known failures

Each of these tests asserts the intended outcome. The CI command selects the green journeys. Run the eight named cases with this command. A passing case is ready to move into CI by dropping the `known_failure_` name prefix and using a loopback ignore reason.

```sh
cargo test --locked --test journeys known_failure_ -- --ignored --nocapture
```

| Finding | Test | Result on the pinned build |
| --- | --- | --- |
| AL-016 | `known_failure_moved_operation` | Moving an operation with the same operationId to another path leaves no named retarget proposal. |
| AL-025 | `known_failure_relative_id` | An anonymous embedded description cannot resolve a relative schema identifier against its own private base. The projected output accepts a string where the schema requires an integer. |
| AL-054 | `known_failure_identity_escape` | The projected Unicode-mode pattern retains an escaped underscore. A valid input gives no verdict before sending. |
| AL-056 | `known_failure_fastapi_login_form` | The nullable string `grant_type=password` is decoded as Base64. The server receives `grant_type=%A5%AB%2C%C2%8A%DD`. |
| AL-057 | `known_failure_nullable_multipart` | Pull omits an upload with a nullable string caption. The separate passing edition test checks the 3.1 meaning of `format: binary`. |
| AL-058 | `known_failure_renamed_path_variable` | Renaming only the placeholder leaves its binding unmatched. Pull should update the path and preserve the caller's input name. |
| AL-070 | `known_failure_malformed_response` | A malformed JSON response gives the caller HTTP 200 and an excerpt. The adapter's JSON reading diagnosis never reaches the caller. |
| AL-076 | `known_failure_nonobject_form` | Pull offers a required array-valued URL-encoded form although only an object can be sent. |

## Adoption findings

The IDs come from the adoption loop's findings register and the round-three draft and results. The expectations follow the later rulings and the pins in this binary, through ob#84, openapi#35 and openapi-client#102. An entry describing an open question records the boundary of the check.

| Finding | What exercises it |
| --- | --- |
| AL-001, AL-002, AL-003 | `patch_editions_and_yaml` imports a file, live URL or stdin, checks YAML status keys, block text, aliases, BOM, CRLF and 1.2 scalars, then checks the encoded path, query, literal header, Accept and exact integer. Empty-response journeys check the allowed wildcard Accept. |
| AL-004, AL-030 | `large_description` imports over 8 MiB of JSON. `many_yaml_nodes` imports over 500,000 YAML values. Both call a pulled operation. |
| AL-005, AL-018, AL-036, AL-050, AL-075 | `acquire_and_repair` checks the location-only refusal, sign-in refusal, effective origin after a redirect, missing Path Item URI and bundling command, incomplete prune, replacement and working call. `nested_reference` checks the URI of a missing request-body schema and validation after the publisher supplies a self-contained description. The Path Item bundling hint and the projection of nested schemas have different coverage. The draft's request to suppress every affected operation is still open. |
| AL-006, AL-042 | `respond_to_a_call` checks the nested location of an output failing an alternative and that stdout withholds the value. `required_inside_a_body` checks the input pointer before sending. |
| AL-007, AL-048, AL-049, AL-088 | `respond_to_a_call` checks the framed code and selected binding plus HTTP status, bounded masked excerpt and Retry-After on stderr. `query_shapes` checks the second-input refusal. The host's machine-readable invocation diagnosis still awaits a CLI contract. The agent's resolved-reference, delivery and per-member reporting requests also remain open. |
| AL-008, AL-009, AL-067 | `media_on_the_wire` checks quoted JSON strings under `text/json`, ASCII and UTF-8 plain text, XML charset labelling and a conflicting XML declaration. |
| AL-010, AL-020, AL-032, AL-047, AL-052, AL-063 | `explain_exclusions` checks a duplicate named query parameter, unmatched template, fragment in a path, two schemes writing Authorization, the disclosed sanitized operationId, grouped and bounded text and complete JSON warning details. `query_shapes` exercises parameter-specific refusals. These are named catalogue shapes. Publisher-specific inventories and every possible diagnostic wording stay with the loop. |
| AL-011, AL-028, AL-034, AL-035, AL-062, AL-079 | `elect_servers` checks ordered, described server alternatives, variable enums, invalid explicit elections, a stored per-operation choice, refused loopback connections and the base URL remedy. It checks that a caller already supplying a base URL avoids the redundant hint. DNS and private-CA failures need a resolver or trust fixture. |
| AL-012, AL-013, AL-021, AL-026, AL-027, AL-051, AL-061, AL-065, AL-078 | `context_and_schemes` checks the 401 repair route, HTTP Basic, bearer, all three API-key placements, OAuth client credentials and password flows with supplied tokens, OIDC, alternatives including undefined and mutualTLS schemes, and an anonymous override with file and piped input. Unix preflights distinguish the browser offer for OIDC from the token-only machine flow. `move_and_refresh_context` checks the 3.0 mutualTLS exclusion. The 3.1 diagnostic names the missing client certificate. Actual third-party sign-in and the full prompt-copy concerns in AL-078 stay outside this fixture. |
| AL-014, AL-043, AL-044 | `rename_a_shared_schema` renames the OBI component, checks it, changes the source and applies at the author's name. It exercises both spellings after an explicit operation alias. `keep_apply_prune_and_replace` checks that prune leaves unrelated additions pending. Plain pull may offer a deleted item again under the scoped-write ruling. |
| AL-015 | `unused_conflict` leaves out an incompatible operation whose binding was removed, while checking and calling the retained operation. |
| AL-016, AL-058 | The two retarget cases in the known-failures table check a moved path and a renamed placeholder separately. Replacing a service at the same target works in `keep_apply_prune_and_replace`. |
| AL-017, AL-024, AL-041 | `authored_media` checks the exact passing but unassessed binding, authored media through apply, both encodings on the wire and the complete-pull requirement for prune. `keep_apply_prune_and_replace` checks narrowed input, a matching keep record, red drift, plain apply preserving it and named apply taking it. |
| AL-019, AL-023 | `edition_registry` reads the supported kinds and adds explicit embedded source data. The add hint leads to a working plain pull. A person's interpretation of a help example requires observation in the adoption loop. |
| AL-022 | `refuse_expression` calls a hand-mapped parameter, checks the curated binding as current and gets the explained pre-dispatch expression refusal. |
| AL-025 | `locate_relative_schema` checks the relative identifier in a loss diagnostic when emitted, then supplies the location and verifies a bad output is withheld. The private-base ruling has a separate known failure. |
| AL-029 | `respond_to_a_call` accepts over 4 MiB, refuses over 32 MiB with the bound, and reaches the caller's deadline before a delayed reply. An elapsed connect timeout needs control over the network path. |
| AL-031, AL-066 | `query_shapes` checks deepObject, the array limit, the `explode: true` repair, empty JSON content values and the second-input count. `refuse_expression` and the media and server journeys also check named causes. |
| AL-033, AL-064, AL-085 | `required_inside_a_body` checks that the stale row names the binding and breaking input change. Plain apply protects an aliased operation, named apply changes it and a call through its alias succeeds. |
| AL-037, AL-038, AL-039 | `patch_editions_and_yaml` checks the re-add hint. `keep_apply_prune_and_replace` checks the replacement warning against an existing binding and the unchanged document after a dry run. `signed_location_hint` uses a harmless query, checks the elision in messages and checks the recorded retrieval URL. ob deliberately stores that URL. |
| AL-040, AL-059 | `combine_catalogues` previews reuse and the incompatible component proposal at a shared name, then separates four sources across both lines with stored prefixes. It calls each operation at its own origin with the expected schema and value. |
| AL-045, AL-069, AL-081 | `move_and_refresh_context` checks copy isolation, per-operation choices across same-kind replacement, and removal with explanation on a kind change. Unix also checks file modes, the repair command, a stale record after a move, noninteractive refusal and an explicit terminal move. |
| AL-046, AL-086 and ob#84 | `redirected_operations` checks all five redirect statuses on both OpenAPI lines, credentials and declared headers on the same-origin, cross-origin and return hops, POST-to-GET and the terminal consent boundary. `combined_credentials` checks a query key on the first hop, its origin grant, cookie and Basic header handling, and redaction of echoed values. |
| AL-053 | `terminal_credential` checks that two empty answers send nothing, three rejected answers stop, a subsequent good answer can be stored and the next call needs no terminal. |
| AL-054, AL-055 | The known pattern case covers the escaped underscore. `acquire_and_repair` checks line, path and both remedies for a plain YAML merge key, including preservation of the OBI. `signed_location_hint` accepts a quoted literal key. |
| AL-056, AL-057 | The known FastAPI cases check nullable form members. `multipart_editions` independently checks bytes, filename, media type, multipart framing and conflicting form charset. A 3.1 `format: binary` string travels as text with a pull warning. |
| AL-060 | The draft reported a private CA failure without verifying the trust setup. This HTTP suite does not install a CA. TLS trust and browser/token-endpoint interoperability need a separate fixture. |
| AL-068, AL-071, AL-072 | The parameter-moving proposal and adapted-output proposal remain open. The proposed fixes for context replacement races and lock waits also remain open. This deterministic command script does not manufacture a scheduling window or pin a new lock policy. |
| AL-070 | `exchange_failures` counts the 21 requests at the redirect ceiling and checks failures for a coded response and a response that violates the operation's schema. The malformed JSON case separately asserts the missing reading diagnosis. The other requested diagnostic refinements remain open. |
| AL-073, AL-074, AL-077, AL-087 | The generator examples retain real shape characteristics such as Huma's read-only schema link, springdoc's wildcard and Swashbuckle's alternate media. Projection of singular `example`, deprecation notices, echoing read-only fields as input and stronger inferred output schemas remain open. |
| AL-076, AL-083 | The impossible-form pull has a named failing case. `authored_media` checks that `validate --kinds` rejects a hand-written wildcard binding media. |
| AL-080, AL-082, AL-084 | The SIGTERM result, machine-readable inventory of orphaned entries and large-enum presentation remain open. `keep_apply_prune_and_replace` does check the operation and binding left by prune. |

Live API outages, publisher credentials, changing hosted descriptions, corpus prevalence, domain-specific results, and human usability belong to the adoption rounds. The local examples reproduce shapes or protocol behavior without redistributing publisher documents. The gate's socket checks use the Rust standard library and ob's existing dependencies.
