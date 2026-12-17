# Moving a source to `local.openapi-3.2.r4`

`local.openapi-3.2.r4` is a private preview kind for OpenAPI 3.2 descriptions. It sits beside `local.openapi-3.2.r3`, which is unchanged and stays the kind a 3.2 description selects.

## What differs

r4 changes only successful 2xx responses in a sequence media type, which means NDJSON, JSON Lines and JSON text sequences, `+json-seq` types included. Where r3 reads such a sequence as one value, r4 gives one output value per record, as each arrives.

- Each record's body value is a one-element array holding that record. Unmapped output and an identity mapping give that same shape, even when the record is itself an array.
- A binding's `output` mapping runs once per record. For records `{"n":2}` and `{"n":5}`, `"output": "$sum(n)"` gives `7` under r3, and `2` then `5` under r4.
- An `output` mapping can suppress a record by giving no value for it.
- An empty sequence gives no value.

Everything else reads as under r3. A complete `application/json` array is still one value. The `failure` mapping, in either form (map or JSONata), still sees the complete representation of a non-2xx response.

`ob invoke` prints each value on its own line as it arrives, and `--frames` prints one output frame per value. A malformed record, or an `output` mapping error, after some values were given ends the call unsuccessfully. The values already printed remain. The exit status and the final error describe the whole call, as for any call that ends with an error. A printed value shows what the service sent, not that the service finished its work.

## What ob never does

ob never picks r4 for you or moves a source to it, and it has no invocation switch or option to aggregate records. A source has r4 only when you name it exactly.

```sh
ob source add tasks.obi.json records --from api.json --kind local.openapi-3.2.r4
```

`ob source add --replace`, `--pull`, `ob source pull` and `--apply` keep the kind a source names, r3 or r4. If you refresh an r4 source with a description of another edition, ob refuses and writes nothing until `--kind` names a kind.

## Moving a source

1. Review every binding on the affected source, not just the one you want to change. Each `output` mapping, and every script that reads `ob invoke`'s output for a sequence operation, now handles one record at a time. `failure` mappings need no change.
2. Do not weaken constraints to make a binding pass. Keep each operation's output schema describing what one value is. Do not loosen a schema, widen a type to accept both an array and a record, or drop a check.
3. If only some bindings want records, split the shared source. Add a second source with the same description under r4 (as above), then point those bindings' `source` at it in your editor.
4. Otherwise change the exact source deliberately. Either edit its `kind` in your editor, or refresh it with `ob source add tasks.obi.json records --from api.json --kind local.openapi-3.2.r4 --replace`. Then run `ob validate tasks.obi.json --kinds`.

Context is stored per source entry, which is its key, kind and data. A source added by a split has none. A refresh that changes the kind removes the stored context, and `--keep-context` does not apply. Editing the kind in your editor deletes nothing, but the old record no longer matches the entry, so no call uses it. `ob context list tasks.obi.json` marks it stale and gives the `ob context remove` command. Either way, store context for the new entry with `ob context set tasks.obi.json records @FILE`.

To move back, name `local.openapi-3.2.r3` the same way.

Nothing here changes the OpenBindings core, its document format or the SDK. The kind is private to this adapter and ob.
