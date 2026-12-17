# CLI journeys

Each journey starts a new `ob` workspace, imports a hand-written service description, and checks what a caller can do with the resulting OBI. The test runs the executable as a child process. A loopback listener records each request before answering it. Each command must exit as expected, and each listener must receive exactly its scripted traffic, including zero requests on a refusal before sending.

The OpenAPI lane covers 3.0.0 through 3.0.4 and 3.1.0 through 3.1.2. It also checks that the installed kind registry imports and invokes descriptions in versions 3.2.0 and 3.2.1. Six small examples reproduce generator conventions from FastAPI, springdoc, NestJS, Swashbuckle, Huma and drf-spectacular. All descriptions were written for this suite. The large JSON and high-node-count YAML exist only while their journeys run.

The adoption loop still runs for discovery. Live publisher availability, changes in generators, the variety of an actual corpus, and whether a person finds a command unaided need independent journeys. These checks preserve particular outcomes the loop found. Their request count is a count at local listeners, including description retrievals and redirect hops.

## Run

From the repository root, on a host that permits loopback sockets, run the native CI step.

```sh
cargo test --locked --test journeys -- --ignored --skip known_failure_ --test-threads=4 --nocapture
```

The output lists the checked method and path at each numbered origin for each journey. The recorder compares the complete request target, including its encoded query. The printed summary drops the query. The limit of four test threads keeps the large inputs from competing with every other journey at once. On macOS the warm debug run checks 203 requests across 57 journeys in about 21 seconds. CI runs this one integration target on Linux, macOS and Windows. Unix also runs the repository's Python pseudo-terminal driver for the human prompts. All three hosts exercise the unattended caller.

For an adoption-round replay, set `OB_JOURNEYS_BIN` to the executable to test. Relative paths resolve from the launch directory before the child changes directory. For example, after building a release binary with Cargo's default target directory, run the following on Unix.

```sh
OB_JOURNEYS_BIN=target/release/ob cargo test --locked --test journeys -- --ignored --skip known_failure_ --test-threads=4 --nocapture
```

In PowerShell, set `$env:OB_JOURNEYS_BIN = (Resolve-Path 'target/release/ob.exe').Path` and run the CI command. Each child gets its own journey's temporary working directory and `OB_CONFIG_DIR`. That selects the file credential store. A loopback recorder also stands in for environment proxies. A proxied request to a local service will have the wrong request target or reach the wrong recorder.

## Extend the suite

For another generator shape, add a case under `frameworks/` and register it in `frameworks.rs`. Supply the description, operation, CLI input, expected HTTP method and target, media headers and body, and the service's reply. Write the wire example independently of the description. The springdoc case shows a path parameter and a wildcard response. The Swashbuckle case checks the elected JSON media type and the refusal when the server sends `text/json`.

For a multi-step task, use `Journey::new(name, origin_count)`. It creates the OBI with `ob init`. Write files with `file`, run commands with `run`, or give a non-seekable stdin stream with `input`. Register synthetic secret values with `protect` before providing them. Every subsequent command checks stdout, stderr and the OBIs for those values. Register each expected exchange on its receiving server **before** running the command. This step calls a pulled operation named `wash` with no response content.

```rust
host.expect(Wire::new("GET", "/wash", "*/*"), Reply::new(204, ""));
assert!(call(&journey, "wash", &[], 0).out.is_empty());
```

Use `Report::json` for `-F json` reports, exact output for stable values, and `says` for meaningful diagnostic fragments. Finish with `journey.finish()`. Use `#[ignore = "requires a loopback socket ..."]` on the test. To run one lane, put its module or test name before Cargo's `--` and pass `--ignored --nocapture`.

For a new kind family, register a sibling module in `tests/journeys.rs`. Its descriptions, commands, services and assertions belong together there. HTTP services can use the existing recorder. For another transport, implement `runner::LocalService` and pass the service instances to `Journey::with_services`. Its `verify` method consumes the current step's expectations, rejects missing or extra calls, and returns checked request descriptions safe to print. Its `shutdown` drains and joins any listener before the last check. It can provide a local `proxy_trap` for any HTTP part of its journey. The process runner owns the isolation, exit checks, output capture, per-command deadline and reporting for every family.

## Adoption findings

The IDs come from the adoption loop's findings register and the round-three draft and results. The expectations follow the later rulings and the pins in this binary, including sdk#132, openapi#42 and openapi-client#105. An entry describing an open question records the boundary of the check.

| Finding | What exercises it |
| --- | --- |
| AL-001, AL-002, AL-003 | `patch_editions_and_yaml` imports a file, live URL or stdin, checks YAML status keys, block text, aliases, BOM, CRLF and 1.2 scalars, then checks the encoded path, query, literal header, Accept and exact integer. Empty-response journeys check the allowed wildcard Accept. |
| AL-004, AL-030 | `large_description` imports over 8 MiB of JSON. `many_yaml_nodes` imports over 500,000 YAML values. Both call a pulled operation. |
| AL-005, AL-018, AL-036, AL-050, AL-075 | `acquire_and_repair` checks the location-only refusal, sign-in refusal, effective origin after a redirect, missing Path Item URI and bundling command, refusal to prune after a partial read, replacement and working call. `nested_reference` checks the URI of a missing request-body schema and validation after the publisher supplies a self-contained description. The Path Item bundling hint and the projection of nested schemas have different coverage. The draft's request to suppress every affected operation is still open. |
| AL-006, AL-042 | `respond_to_a_call` keeps the output and checks its nested failure separately with `ob validate`. `required_inside_a_body` reports the stale input pointer through explicit validation and demonstrates sending the value unchanged. |
| AL-007, AL-048, AL-049, AL-088 | `respond_to_a_call` checks the framed code and selected binding plus HTTP status, bounded masked excerpt and Retry-After on stderr. `query_shapes` checks the second-input refusal. The host's machine-readable invocation diagnosis still awaits a CLI contract. The agent's resolved-reference, delivery and per-member reporting requests also remain open. |
| AL-008, AL-009, AL-067 | `media_on_the_wire` checks quoted JSON strings under `text/json`, ASCII and UTF-8 plain text, XML charset labelling and a conflicting XML declaration. |
| AL-010, AL-020, AL-032, AL-047, AL-052, AL-063 | `explain_exclusions` checks a duplicate named query parameter, unmatched template, fragment in a path, two schemes writing Authorization, the disclosed sanitized operationId, grouped and bounded text and complete JSON warning details. `query_shapes` exercises parameter-specific refusals. These are named catalogue shapes. Publisher-specific inventories and every possible diagnostic wording stay with the loop. |
| AL-011, AL-028, AL-034, AL-035, AL-062, AL-079 | `elect_servers` checks ordered, described server alternatives, variable enums, invalid explicit elections, a stored per-operation choice, refused loopback connections and the base URL remedy. It checks that a caller already supplying a base URL avoids the redundant hint. DNS and private-CA failures need a resolver or trust fixture. |
| AL-012, AL-013, AL-021, AL-026, AL-027, AL-051, AL-061, AL-065, AL-078 | `context_and_schemes` checks the 401 repair route, HTTP Basic, bearer, all three API-key placements, OAuth client credentials and password flows with supplied tokens, OIDC, alternatives including undefined and mutualTLS schemes, and an anonymous override with file and piped input. Unix preflights distinguish the browser offer for OIDC from the token-only machine flow. `move_and_refresh_context` checks the 3.0 mutualTLS exclusion. The 3.1 diagnostic names the missing client certificate. Actual third-party sign-in and the full prompt-copy concerns in AL-078 stay outside this fixture. |
| AL-014, AL-043, AL-044 | `rename_a_shared_schema` renames the OBI component, checks it, changes the source and applies at the author's name. It exercises both spellings after an explicit operation alias. `renamed_operation_alias` checks both possible renames, adds the chosen alias and calls the new path by both names after one selective pull. `keep_apply_prune_and_replace` checks that prune leaves unrelated additions pending. Plain pull may offer a deleted item again under the scoped-write ruling. |
| AL-015 | `unused_conflict` leaves out an incompatible operation whose binding was removed, while checking and calling the retained operation. |
| AL-016, AL-058 | `moved_operation` applies the retarget proposal and calls the new path. `renamed_path_variable` calls the repaired binding with the original input name. Replacing a service at the same target works in `keep_apply_prune_and_replace`. |
| AL-017, AL-024, AL-041 | `authored_media` checks that both bindings are current under their selected media, retain their selections through apply and prune, and send the two encodings on the wire. `keep_apply_prune_and_replace` checks narrowed input, a matching keep record, red drift, plain apply preserving it and named apply taking it. `an_unusable_response_media_cannot_be_kept` checks a conflicting response profile with and without a matching keep record. It applies the repair, checks the parameter-only mismatch advice, then accepts the other profile through a broader current binding. |
| AL-019, AL-023 | `edition_registry` reads the supported kinds and adds explicit embedded source data. The add hint leads to a working plain pull. A person's interpretation of a help example requires observation in the adoption loop. |
| AL-022 | `invoke_unassessed_expression` calls a hand-mapped parameter, checks the curated binding as current and calls an expression before and after keeping the unassessed binding. |
| AL-025 | `embedded_relative_id` checks projection by a relative identifier without a source location and explicitly validates a nonconforming output after delivery. `locate_relative_schema` follows a pointer to a schema with a relative identifier, then checks a bad output after adding a location. |
| AL-029 | `respond_to_a_call` accepts over 4 MiB, refuses over 32 MiB with the bound, and reaches the caller's deadline before a delayed reply. An elapsed connect timeout needs control over the network path. |
| AL-031, AL-066 | `query_shapes` checks deepObject, the array limit, the `explode: true` repair, empty JSON content values and the second-input count. `invoke_unassessed_expression` and the media and server journeys also check named causes. |
| AL-033, AL-064, AL-085 | `required_inside_a_body` checks that the stale row names the binding and breaking input change. Plain apply protects an aliased operation, named apply changes it and a call through its alias succeeds. |
| AL-037, AL-038, AL-039 | `patch_editions_and_yaml` checks the re-add hint. `keep_apply_prune_and_replace` checks the replacement warning against an existing binding and the unchanged document after a dry run. `signed_location_hint` uses a harmless query, checks the elision in messages and checks the recorded retrieval URL. ob deliberately stores that URL. |
| AL-040, AL-059 | `combine_catalogues` previews reuse and the incompatible component proposal at a shared name, then separates four sources across both lines with stored prefixes. It calls each operation at its own origin with the expected schema and value. |
| AL-045, AL-069, AL-081 | `move_and_refresh_context` checks copy isolation, per-operation choices across same-kind replacement, and removal with explanation on a kind change. Unix also checks file modes, the repair command, a stale record after a move, noninteractive refusal and an explicit terminal move. |
| AL-046, AL-086 and ob#84 | `redirected_operations` checks all five redirect statuses on both OpenAPI lines, credentials and declared headers on the same-origin, cross-origin and return hops, POST-to-GET and the terminal consent boundary. `combined_credentials` checks a query key on the first hop, its origin grant, cookie and Basic header handling, and redaction of echoed values. |
| AL-053 | `terminal_credential` checks that two empty answers send nothing, three rejected answers stop, a subsequent good answer can be stored and the next call needs no terminal. |
| AL-054, AL-055 | `identity_escape` covers the escaped underscore. `acquire_and_repair` checks line, path and both remedies for a plain YAML merge key, including preservation of the OBI. `signed_location_hint` accepts a quoted literal key. |
| AL-056, AL-057 | `fastapi_login_form` and `nullable_multipart` check nullable form members. `multipart_editions` independently checks bytes, filename, media type, multipart framing and conflicting form charset. `fastapi_upload_file` sends a required file with and without optional typeless `alt_text`. The same Base64 input sends decoded file bytes in 3.1.0 and 3.1.1 and a text part in 3.1.2. |
| AL-060 | The draft reported a private CA failure without verifying the trust setup. This HTTP suite does not install a CA. TLS trust and browser/token-endpoint interoperability need a separate fixture. |
| AL-068, AL-071, AL-072 | The adapter preserves an authored member when its parameter moves to a single usable slot. Its tests cover that move. The command journeys cover a renamed path parameter. The adapted-output proposal and concurrent context cases have no journey here. |
| AL-070 | `exchange_failures` counts the 21 requests at the redirect ceiling and checks failures for a coded response and an unexpected media type. The malformed JSON case separately asserts the missing reading diagnosis. The redirect cases check the limit and cross-origin query-credential explanations. |
| AL-073, AL-074, AL-077, AL-087 | The springdoc fixture requests JSON for its object-valued wildcard and the Swashbuckle fixture checks both elected and off-media responses. Huma's read-only schema link occurs in a response here. The adapter tests cover singular examples and 3.1 read-only request properties. Deprecation notices on current entries remain open. |
| AL-076, AL-083 | `exclude_nonobject_form` checks the omitted operation, its source pointer, reason code and OA31-073. `authored_media` checks that `validate --kinds` rejects a hand-written wildcard binding media. |
| AL-080, AL-082, AL-084 | The SIGTERM result, machine-readable inventory of orphaned entries and large-enum presentation remain open. `keep_apply_prune_and_replace` does check the operation and binding left by prune. |
| AL-051, AL-078 | `pulled_sign_in_and_basic_prompts` checks the loopback browser offer and terminal echo for Basic credentials from a pulled description. |
| AL-090, AL-104 | `context_and_schemes` checks the cause of an input-independent preflight refusal. `split_inventory_and_schema_loss` counts files in the inventory and in a loss without a loader. |
| AL-109, AL-110, AL-114 | `selected_success_media` checks the selected JSON response and the NDJSON refusal. It also checks a binding with no selector that advertises both JPEG and PNG and reads either response as Base64. `narrowed_response_media` checks the stale removal proposal after a second equivalent media type appears, then verifies the kept and applied Accept headers. `discord_binary_part` checks decoded file bytes and `explicit_structured_suffix_media` checks the concrete vendor media on the wire. |

Live API outages, publisher credentials, changing hosted descriptions, corpus prevalence, domain-specific results, and human usability belong to the adoption rounds. The local examples reproduce shapes or protocol behavior without redistributing publisher documents. The gate's socket checks use the Rust standard library and ob's existing dependencies.
