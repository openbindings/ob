# PATCH request media

The built-in OpenAPI kinds for Swagger 2.0 and OpenAPI 3.0, 3.1 and 3.2 follow one rule for the media type of a PATCH request body. This page explains the rule, what pull, refresh and invoke do when a binding must choose, and how to update a binding.

## How ob picks the media type

For a PATCH call that supplies a body, ob honors the constraints and defaults the description declares and the declared type a binding names in `media`. Without `media`, ob uses the only concrete type the description declares. Among demonstrably equivalent types, such as `application/json` beside an equivalent `text/json`, ob sends `application/json`.

## When the binding chooses

Some descriptions leave the meaning of a PATCH body open. The binding then names the type in its existing `media` member. These cases need a choice.

- A sole `*/*` or `application/*` whose format the description does not establish.
- JSON Patch (`application/json-patch+json`) beside `text/plain`.
- JSON Patch beside JSON Merge Patch (`application/merge-patch+json`).

The order of the declarations never decides, and neither do the formats ob can encode.

## Pull, refresh and invoke

`ob source pull` still reports such an operation and explains the choice it needs. It writes no binding for it, since a binding without `media` could not send the body.

Pull and preflight report what a binding can send. Invoke settles the media for each call from the body the call supplies. A binding without `media` is refused when a call supplies the body. The refusal comes before any request. A call that leaves an optional body out sends no body and no `Content-Type`, so the binding still works for those calls.

A refresh with `ob source add --replace`, and any later pull, keeps the `media` a binding names. ob never moves the binding to another declared type. When the refreshed description no longer declares that type, the checks that report it depend on whether the body is required.

- For a required body, the refresh names the binding, `ob validate --kinds` reports it at the binding's `media` member, and `ob invoke --preflight` refuses it and gives the reason.
- For an optional body, the binding still works for calls that leave the body out. The refresh reports the replaced source and suggests a pull. `ob source pull --check` reports the binding as unassessed with reason `openbindings.openapi.media-unmatched`, points its remedy at the binding's `media` member and changes nothing. Preflight passes, and a call that supplies the body is refused before any request.

For a binding without `media`, the description may establish one format for the body. When a refresh with `ob source add --replace` changes that format, for example from JSON Merge Patch to JSON Patch, the refresh warns and names the binding with the old and new formats, with or without `--pull`. When the refresh leaves the format open, for a required or an optional body, the warning names the old format and says there is no single format. For a required body left open, `ob invoke --preflight` also refuses the binding. A dry run says the format would change. The warning reports the format the description establishes, whether or not ob can encode it. The binding's data stays as written, and the exit status is unchanged. Set the binding's `media` to the type the service expects. ob compares the old entry only when the document already holds it, so `ob source pull` and a first add report no such change.

Other methods work as before.

## Updating a binding

1. Run `ob source pull tasks.obi.json api --check` to see each PATCH operation that needs a choice.
2. Add `media` to the binding's data, naming the declared type the service expects. A binding that relied on ob reading a wildcard body as JSON needs `"media": "application/json"`. For an operation the pull left unbound, write the binding in your editor, and add the operation under `operations` if the document has none.

```json
"updateTask.api": {
  "operation": "updateTask",
  "source": "api",
  "data": {"path": "/tasks/{id}", "method": "patch", "media": "application/json"}
}
```

3. Check the binding. For an optional body, preflight passes even when a refresh withdrew the type, and the pull check reports the binding.

```sh
ob validate tasks.obi.json --kinds
ob invoke tasks.obi.json updateTask --preflight
ob source pull tasks.obi.json api --check
```

## Limits

- A binding names one media type. To send both JSON Patch and JSON Merge Patch, write a binding for each.
- When the body is optional, a binding without `media`, or with a type a refresh withdrew, passes `ob invoke --preflight`. A call that supplies the body is still refused before any request. After a refresh, `ob source pull --check` reports a binding whose type was withdrawn.
- The choice comes only from the binding's `media`. ob has no command-line option for it.
- When ob cannot read the old or new description in full, for example past a size limit, the refresh warns that it could not compare the formats of bindings without `media`. It names no binding and does not check each binding on its own.
