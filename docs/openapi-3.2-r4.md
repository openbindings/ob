# OpenAPI 3.2 with `local.openapi-3.2.r5`

`local.openapi-3.2.r5` is the built-in preview kind for OpenAPI 3.2 descriptions. ob chooses it automatically, so adding a 3.2 description needs no `--kind`.

```sh
ob source add tasks.obi.json records --from api.json
```

`ob kind` lists the nine built-in kinds in this order.

1. `local.openapi-3.2.r5` for OpenAPI 3.2
2. `local.openapi-3.1.r4` for OpenAPI 3.1
3. `local.openapi-3.0.r4` for OpenAPI 3.0
4. `local.openapi-2.0.r4` for Swagger 2.0
5. `local.usage-7.7.r2` for a [command-line program](command-line-programs.md)
6. `local.mcp.r1` for an MCP server
7. `local.operation-graph.r1` for an [operation made of others](operation-graphs.md)
8. `local.json-literal.r1` for a fixed answer
9. `local.jsonata.r2` to evaluate an expression once after input ends

## One value per record

For a successful 2xx response in a sequence media type, r5 gives one output value per record, as each record arrives. Sequence media types are NDJSON, JSON Lines and JSON text sequences, `+json-seq` types included.

- The value is the record itself. It is an array only when the record is one. Unmapped output and an identity mapping give the record unchanged.
- A pointer selects one value per record. With `"output":{"pointer":"/n"}`, `{"n":2}` then `{"n":5}` gives 2 then 5. A missing member fails the call. A null member gives null.
- In an `output` member map, `"*"` places the members of a record that is an object. Any other record fails the call.
- An empty sequence gives no value.
- An empty line in an NDJSON response is no record and is skipped. A blank line in JSON Lines fails the call.

A complete `application/json` array is one value. A `failure` list can admit specific HTTP statuses as answers. Select only facts the caller may receive. Do not infer the outcome of a write from the status alone.

`ob invoke` prints each value on its own line as it arrives, and `--frames` prints one output frame per value. A malformed record, or an `output` mapping error, after some values were given ends the call unsuccessfully. The values already printed remain. The exit status and the final error describe the whole call, as for any call that ends with an error. A printed value shows what the service sent, not that the service finished its work. ob's limits of 32 MiB and 1,000,000 JSON values hold for each record or event, not for the stream.

An event stream (`text/event-stream`) works the same way. Each event is an object with its text in `data`, and `event`, `id` and `retry` where the service sent them.

### In OpenAPI 3.0 and 3.1

There a binding gives the whole response as one value unless it asks for more. A pull says so, and what to change:

```json
"chat.api": {
  "operation": "chat",
  "source": "api",
  "data": {
    "path": "/chat",
    "method": "get",
    "responseMedia": "text/event-stream",
    "responseRecords": true,
    "output": {"pointer": "/data"}
  }
}
```

The pointer gives each event’s text. A final `[DONE]` marker stays text. To interpret it, use an operation with a separate invocation for each event. A later failure can follow already delivered values. Set the output schema to describe one value.

## Mixed response parts

For a final 2xx `multipart/mixed` response, ob reads complete parts in order. A JSON part containing `[8,9]` gives one array. A complete nested mixed body gives one array of decoded children at the outer position. No partial inner array escapes. Apply an output selection once at the outer position. Describe each value in the operation's output schema.

Check the final exit status. Invalid JSON in a later part can fail the call after ob has printed values. A broken HTTP transfer can still fail it after the closing delimiter. Earlier values and any effects they triggered remain. Repeating the call can repeat those effects.

For a text, JSON or binary part, ob decodes Base64 and quoted-printable transfer encodings before mapping the body. It does not split nested multipart bodies or deliver individual parts from non-2xx responses.

## What OpenAPI 3.2 requests need

**Check existing bindings.** An empty `input` map or one with constants alone can now send a request on `false`, `null` or an array. A map with any member lookup, including an optional lookup or a rest slot, still requires an object when given a value. If an action requires a positive acknowledgment, [check it explicitly](operation-graphs.md#write-a-graph).

- A QUERY, and a method under `additionalOperations`, follows the rule for a PATCH body. Where the description declares several types or a range, the binding names the type in `media`. [patch-media.md](patch-media.md) explains it.
- `deepObject` takes an object. A string, a number or an array under it is refused, and a pull leaves such a parameter out. OpenAPI 3.0 and 3.1 still send a string or a number.
- A list of parts and a sequence of records are each given as an array, as the next two sections show.
- `partMedia` chooses the type of a body's part. `querystringPartMedia` does the same for a member of a form that is the whole query (`in: querystring`), where the member's `contentType` is a list or a range that leaves the type open. For a list, a pull writes the first concrete type and names the others. For a range alone it cannot choose, so write the type in the binding's data, as in `"querystringPartMedia": {"filter": "application/json"}`.
- A line break in a text value goes as given: a line feed is `%0A` in a query and in a URL-encoded body. OpenAPI 3.0 and 3.1 instead ask for `%0D%0A` in a URL-encoded body and in a query parameter declared with a text `content` type. A value that has a `style` keeps its line breaks in every version.

### A list of parts

A request body under `multipart/mixed`, `multipart/related` or any other `multipart` type but `multipart/form-data` has parts without names. The operation takes an array with one item for each part, in the order they are sent. A file is given in Base64.

```sh
ob invoke tasks.obi.json addAlbum --input '{"payload":[{"title":"Glaze"},"R0lGMQ==","R0lGMg=="]}'
```

`multipart/form-data` takes an array too where the description's schema allows one. Each item is an object with one member, the field. The fields keep that order, and a name can stand twice: `[{"note":"a"},{"note":"b"}]`.

In the binding, a part is then named by its place, counted from `0`, and `"*"` stands for every part that the description gives no place of its own. A part's own headers come from `partHeaders` in the input map. Its keys start with `/` and point into the body.

```json
"addAlbum.api": {
  "operation": "addAlbum",
  "source": "api",
  "data": {
    "path": "/albums",
    "method": "post",
    "partMedia": {"*": "image/gif"},
    "input": {"body": "payload", "partHeaders": {"/1": "firstPhoto"}}
  }
}
```

With this binding, `"firstPhoto": {"Content-Location": "one.gif"}` in the input gives the second part that header. Add the member to the operation's input schema too. Only a header that the description declares for the part can be sent. A pull names those headers and the slot to add for them. A call without a required one is refused.

### A sequence of records or events

A body under JSON Lines, NDJSON, a JSON text sequence or `text/event-stream` is one array, with an item for each record or event. `{"payload":[{"n":1},{"n":2}]}` sends two lines of JSON Lines. An empty array sends an empty body. An event is an object, with its text in `data`. The whole array is read before the request is sent.

A string is refused for a sequence, for a list of parts and for a form inside another, unless the description declares a coding such as `contentEncoding: base64` for it. A sequence as one named field of a form, and a form inside a field of a URL-encoded body, cannot be sent yet. A pull leaves out such a body field, or the operation where the field is required, and says so.

### A query that is one value

Under `in: querystring` with a type other than a form, the whole query is one value: JSON, text, an array for a sequence, or Base64 for anything else. ob percent-encodes it once, so `a[0]=b` as text goes as `?a%5B0%5D%3Db`.

Some services expect the text with an encoding of its own, which a description cannot say. Then encode the value yourself and add `"querystringEncoded": true` to the binding's data. ob sends it as given, and refuses a space, a `#` or an incomplete percent escape in it.

## Combining records yourself

ob has no switch or option that combines records into one value. If you want one result for the whole response, combine the printed values yourself. With the records above and a binding with no `output` mapping, each printed value is a record, and this prints `7`.

```sh
ob invoke tasks.obi.json listRecords > records.jsonl &&
  jq -s 'map(.n) | add' records.jsonl
```

The `&&` runs `jq` only after a successful call. A call that ends with an error can leave some values in the file.

## Shared sources

A source's kind applies to every binding on it. When several bindings share a source, they all read sequences one record at a time. No binding can keep the retired format. A binding whose callers need a whole response as one value gets it by combining records as above.

An old development file may hold two sources with the same description, one for each format. Point the bindings of the old source at the r4 source in your editor and remove the old source, or migrate it as below.

## Older OpenAPI 3.2 previews

The previous r3 and r4 kinds are retired. Preserve the original document.
Create and inspect a separate r5 document. No expression migrates by renaming
a kind. A computed input needs an earlier operation. A computed output needs
a later one. Account for data disclosure and any effects before a failure.

## Migrating an old development file

1. Review every binding and every consumer of a sequence. Replace any embedded computations. Check the meaning of every admitted status and the facts an operation can expose.
2. Do not weaken constraints to make a binding pass. Keep each operation's output schema describing what one value is. Do not loosen a schema, widen a type to accept both an array and a record, or drop a check.
3. Change the kind deliberately. Either refresh the source with the command below, or edit its `kind` in your editor. Then check the result.

```sh
ob source add tasks.obi.json records --from api.json --kind local.openapi-3.2.r5 --replace
ob validate tasks.obi.json --kinds
```

Context is stored per source entry, which is its key, kind and data. A refresh that changes the kind removes the stored context, and `--keep-context` does not apply. Editing the kind in your editor deletes nothing, but the old record no longer matches the entry, so no call uses it. `ob context list tasks.obi.json` marks it stale and gives the `ob context remove` command. Either way, store context for the new entry with `ob context set tasks.obi.json records @FILE`.

## Other editions

A refresh keeps a 3.2 source's kind. Given a description of another edition, it refuses and writes nothing until `--kind` names a kind. `local.openapi-3.1.r4` and `local.openapi-3.0.r4` work as before.

Nothing here changes the OpenBindings core, its document format or the SDK. The kind is private to this adapter and ob.
