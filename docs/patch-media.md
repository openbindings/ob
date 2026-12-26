# Request media a binding must choose

For most requests, the media type says only how the body is written. For a PATCH it also says what the request does: a JSON Patch document changes an item in another way than a JSON Merge Patch does. The same holds where a patch document type stands beside another type under any method, and in OpenAPI 3.2 for a QUERY and for a method under `additionalOperations`.

The built-in OpenAPI kinds for Swagger 2.0 and OpenAPI 3.0, 3.1 and 3.2 follow one rule for the media type of such a body. This page explains the rule, what pull, refresh and invoke do when a binding must choose, and how to update a binding.

## How ob picks the media type

For such a call that supplies a body, ob honors the constraints and defaults the description declares and the declared type a binding names in `media`. Without `media`, ob uses the only concrete type the description declares. Among demonstrably equivalent types, such as `application/json` beside an equivalent `text/json`, ob sends `application/json`.

## When the binding chooses

Some descriptions leave the meaning of the body open. The binding then names the type in its existing `media` member. These cases need a choice.

For a PATCH, and in OpenAPI 3.2 for a QUERY and an additional method:

- A sole `*/*` or `application/*` whose format the description does not establish.
- Several declared types that are not equivalent, such as JSON Patch (`application/json-patch+json`) beside `text/plain` or beside JSON Merge Patch (`application/merge-patch+json`).

For any other method with a body, such as POST and PUT:

- A string body whose only declared type is `*/*`, under POST and PUT and in Swagger 2.0 under every method. An object there goes as JSON.
- In Swagger 2.0, several declared types without JSON among them, such as `application/xml` beside `text/xml`, and a string body where a declared type carries text or the description declares no type.
- A Swagger 2.0 form that can go as `application/x-www-form-urlencoded` or as `multipart/form-data`. Where the form can hold a file, name `multipart/form-data`: it sends a file as a file. Under `application/x-www-form-urlencoded`, `ob` sends a file as Base64 text in an ordinary field, and `ob source pull` and `ob validate --kinds` mention a binding that chooses this. Without `media`, a call that sends a file goes as `multipart/form-data`, and one without a file is refused.
- A patch document type beside another declared type. The patch document types are JSON Patch, JSON Merge Patch, `application/json-patch-query+json`, `application/senml-etch+json`, `application/xml-patch+xml`, `application/yang-patch+json` and `application/yang-patch+xml`.

The order of the declarations never decides, and neither do the formats ob can encode. In 3.2, a declared type that cannot carry the body, such as `multipart/mixed` for a body that is no array, counts too. A sole type needs no choice, and neither does JSON beside a form or text under POST or PUT.

## Pull, refresh and invoke

`ob source pull` still reports such an operation and explains the choice it needs. It writes no binding for it, since a binding without `media` could not send the body.

Pull and preflight report what a binding can send. For a required body left open, preflight refuses the binding. A QUERY always counts as having a body, whatever its description says of it. Invoke settles the media for each call from the body the call supplies. A binding without `media` is refused when a call supplies the body. The refusal comes before any request. A call that leaves an optional body out sends no body and no `Content-Type`, so the binding still works for those calls.

A refresh with `ob source add --replace`, and any later pull, keeps the `media` a binding names. ob never moves the binding to another declared type. When the refreshed description no longer declares that type, the checks that report it depend on whether the body is required.

- For a required body, the refresh names the binding, `ob validate --kinds` reports it at the binding's `media` member, and `ob invoke --preflight` refuses it and gives the reason.
- For an optional body, the binding still works for calls that leave the body out. The refresh reports the replaced source and suggests a pull. `ob source pull --check` reports the binding as unassessed with reason `openbindings.openapi.media-unmatched`, points its remedy at the binding's `media` member and changes nothing. Preflight passes, and a call that supplies the body is refused before any request.

For a binding without `media`, the description may establish one format for the body. When a refresh with `ob source add --replace` changes that format, for example from JSON Merge Patch to JSON Patch, the refresh warns and names the binding with the old and new formats, with or without `--pull`. When the refresh leaves the format open, for a required or an optional body, the warning names the old format and says there is no single format. For a required body left open, `ob invoke --preflight` also refuses the binding. A dry run says the format would change. The warning reports the format the description establishes, whether or not ob can encode it. The binding's data stays as written, and the exit status is unchanged. Set the binding's `media` to the type the service expects. ob compares the old entry only when the document already holds it, so `ob source pull` and a first add report no such change. The refresh gives this warning for a body under every method but GET and HEAD.

## Updating a binding

1. Run `ob source pull tasks.obi.json api --check` to see each operation that needs a choice.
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
