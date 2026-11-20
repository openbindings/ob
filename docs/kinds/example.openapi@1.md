# example.openapi@1

This kind realizes an OpenBindings binding as one HTTP operation described by an OpenAPI 3.1 document in JSON or YAML. Its identifier is the exact string `example.openapi@1`. Case, punctuation and version-like segments are significant. There is no lookup at the identifier or at the specification link printed in J27. The machine-readable source and binding schemas and the execution disclosures are in [descriptor.json](src/kinds/openapi/descriptor.json).

## 1. Source data and check

Source data is required. It is an object with exactly one of the following members.

| Member | Value | What check returns |
| --- | --- | --- |
| `origin` | Absolute HTTP or HTTPS document URL | The original source data, after one successful GET. Pull and invoke read the URL afresh. |
| `fetch` | Absolute HTTP or HTTPS document URL | After one successful GET, `{"artifact": <document as JSON>}`. The acquisition URL is discarded. |
| `artifact` | OpenAPI 3.1 document as a JSON object | The embedded document, without a request. |

Check returns the kind, the completed data and a description formed by joining `info.title` and `info.version` with one space. It requires an OpenAPI 3.1 patch version, both info strings, and at least one of the object members `paths`, `webhooks` or `components`. Pull determines which individual operations the engine can represent. A hand-authored `fetch` still reads its URL when used directly. The stored result of a successful fetch check is embedded and subsequent uses make no artifact request. A pull of a hand-authored fetch proposes this completed data on the source as a dangerous change, since applying it fixes the artifact at that version.

Acquisition uses one GET to the given HTTP destination. User information and fragments are rejected. The transport must preserve the authored path and query. Consecutive values for a repeated query name are preserved. Encodings or interleaved parameter groups that would change on serialization are refused before dispatch. The response must be a complete 2xx response containing the document in JSON or YAML. YAML is read through the engine's JSON-compatible loading profile: one YAML 1.2 document, core-schema scalars, string keys (quote status codes such as `'200'`), and acyclic aliases expanded within the limits; custom tags and merge keys are refused. A fetched YAML document is embedded as its JSON equivalent, so its comments and scalar spellings are not kept. A 401 without document credentials elicits a context challenge for `documentToken`. A supplied token travels as bearer authorization on the artifact request only. An unsupported format, unavailable source, or incomplete response cannot yield a checked source. The provider never follows a document reference to fetch more resources.

## 2. Binding data and the HTTP contract

Binding data is required. It is an object with a single string member `target`, for example `{"target":"#/paths/~1tasks~1{id}/get"}`. Its value is a literal `#/paths/`, a JSON Pointer token for an absolute path template, a slash, and a lower-case HTTP method from OpenAPI 3.1. Encode `~` as `~0` and `/` as `~1` in the path token. The pointer names an operation in this source. It carries neither an operation ID nor a URL to call.

| Operation declaration | Invocation input |
| --- | --- |
| Request body and no parameters | The bare body value |
| One path parameter and no body | The bare parameter value |
| Several parameters, a non-path parameter, or both parameters and body | One object with the effective OpenAPI parameter names and, if present, the body under `body` |
| No parameters or body | An empty object or an empty input stream |

The engine handles parameter serialization for the declared locations and styles it implements. A collision between parameter names, or between a parameter and the reserved body field when a body exists, prevents projection. The input schema marks required parameters and a required body. For media selection the provider prefers `application/json`, then the first representable request declaration. Finite application/json and concrete application subtypes with a `+json` suffix carry exact JSON values. Media type matching is case-insensitive and accepts an optional UTF-8 charset. UTF-8 `text/plain` carries a string. A request without a required value or with an unknown field fails before the operation is sent.

The output is the bare response value. A declared response without content produces no output when its body is empty. Distinct declared body schemas become alternatives in the output schema, including declared HTTP error representations. For example, a declared 404 problem document is an output value. A response media type the provider cannot decode, such as `application/xml` beside `application/json`, is left out of the output schema; the pull reports each such response as a `lossy` entry on the added binding, with reason `example.openapi.media` and details naming the status and the media types left out. A response whose content offers no media type the provider decodes prevents projection. Every operation request sends `Accept` listing the decodable response media types, each once, in declaration order. Undeclared status, a redirect, an unsupported or unmatched content type, malformed JSON, invalid UTF-8 for text, incomplete delivery or unexpected bytes in a bodyless response fail invocation, with the codes in section 4. The provider emits at most one output.

For example, given the server `https://api.example.com/v1` and a body-only operation at `#/paths/~1tasks/post`, input `{"title":"Ship the release"}` becomes the body of `POST /v1/tasks`. A declared 201 JSON body becomes one output value.

## 3. Pull and reconciliation

Pull reads the embedded document or acquires the URL once. Its inventory contains callable operations under `paths`. **Webhooks are excluded** because they describe calls into a receiver. Each declared webhook gets an `excluded` report entry citing `example.openapi@1 section 3`. Callbacks, streaming, unsupported media and security mechanisms, and references that the finite, self-contained implementation cannot resolve receive an omission or discovery limitation. Independent representable operations can still be offered.

A unique valid OpenBindings `operationId` becomes the offered operation name. Without a valid ID the name is readable: the lowercase method followed by each run of ASCII letters and digits in the path, its first character upper-cased, so `GET /tasks/{id}/done` is offered as `getTasksIdDone` and `GET /` as `get`. When another operation's ID or readable name is the same, or the path has a character outside ASCII, the name is instead `http.<lowercase method>.<lowercase hex of the UTF-8 path>`, which no two operations share. Colliding IDs are omitted. A new binding uses `<offered operation>.<source key>` and records the target pointer. Referenced local `#/components/schemas/Name` schemas are offered once under `schemas/Name` and schema references are relocated to `#/schemas/Name`. Boolean schemas and exact number values are preserved. This mapping handles the OpenAPI 3.1 base dialect and JSON Schema 2020-12. Other dialects, schema resource identifiers, anchors, dynamic references and references outside this mapping require a different projection. Literal values in examples and constants are data.

Pull reconciles the selected source's bindings. An unreadable binding or an ambiguous move is left unassessed and never receives a duplicate binding. A current target takes precedence. When an old target vanishes, a matching operation ID can identify a move. An identical existing operation, including one found through an alias, can be reused. Colliding contracts produce a conflict. The SDK compares schema identity and the direction of slot changes. Changed slots and targets are proposals on stale rows. A changed named schema is conservatively marked dangerous. A missing target is unmatched when discovery was exhaustive. An unresolved comparison or unreadable binding is unassessed. The SDK checks the proposed additions against the input document. Pull returns additions and a report, and never edits a file or dispatches an API operation.

## 4. Invocation, context and execution

The invoker resolves the named binding and its source through the SDK, decodes their data, chooses the first effective OpenAPI server with its declared defaults, and prepares the method, target, parameters and body through the engine. A relative server resolves against the retained source URL. An embedded source with a relative or default server needs `serverOrigin` in runtime context. Supply an absolute HTTP(S) origin with an optional port. Context is never included in a checked source, report or operation output.

The destination rule applies to every request, with or without credentials. A document read at a URL (`origin`, or a hand-authored `fetch`) is read afresh for each call, so its servers can change between calls; every request therefore goes only to that document URL's origin (scheme, host and port). When the prepared target, or the first server with its variables at their defaults, names another origin, the call is not sent and a context challenge asks for `serverOrigin`. A supplied `serverOrigin` is then the one origin permitted, and a target outside it fails with `example.openapi.server-origin`. An embedded document is the source the author keeps, so its servers are used as written.

Supported security alternatives are HTTP bearer, OAuth2 with a supplied bearer token, and API keys. Context contains nonempty strings under the exact scheme names. Every requirement in one alternative must be met. The first satisfiable alternative wins, including anonymous access when offered. When none is satisfied, the challenge follows the [context document](https://github.com/openbindings/interfaces/tree/main/context): one object per supported alternative, as `oneOf` branches when there are several. A branch is titled `Access token` or `API key` by its schemes, joined with "and" when it needs several, and a title that would repeat adds the scheme names in parentheses. Each property is a nonempty `writeOnly` string with the scheme's description. An OAuth2 scheme's property carries the `oauth2` annotation: the authorization and token endpoints, taken first from the authorization code flow, and the scopes the requirement names, with their descriptions. The provider neither obtains nor refreshes tokens. API credentials are scoped to the permitted origin: the live document URL's origin, or the selected absolute server origin for an embedded source, or `serverOrigin` when supplied. The engine checks the credential destination before dispatch. The keys `documentToken` and `serverOrigin` are reserved.

Preflight can read a live artifact and return a context challenge. It never calls the API operation. Invoke waits for end-of-input, rejects a second item, and makes one operation request once the target, input and context are ready. A live source can therefore require two HTTP exchanges per invocation. The supplied native transport sends HTTP/1.1 without automatic replay or redirects. Cancellation drops outstanding work. A cancelled request already dispatched may have reached the server.

The descriptor discloses `executes: false` for check, pull and invoke. None launches a local program. Invocation performs the HTTP method the author described, including methods that change remote state. The artifact and raw response body limits are 4 MiB and the engine nesting limit is 64. A document or response body over 4 MiB fails with `example.openapi.too-large`. The generated pull inventory has an 8 MiB retention budget including a minimum charge per entry. Other engine and SDK admission limits still apply. The native transport sets a 10-second connection timeout and a 30-second request timeout. Provider diagnostics use fixed messages and omit credential values, payloads, response headers such as a redirect's location, and raw transport messages. A message names at most a parameter name from the document or an HTTP status number. The codes are:

| Code | Cause |
| --- | --- |
| `example.openapi.source-data`, `example.openapi.document`, `example.openapi.url`, `example.openapi.acquisition` | Source data, the document or its acquisition cannot be used. |
| `example.openapi.redirected` | The document URL or the API answered with an undeclared redirect, which is not followed. |
| `example.openapi.too-large`, `example.openapi.too-deep` | A document or response body passed the 4 MiB or 64-level limit. |
| `example.openapi.target` | The binding data does not name an operation of the document. |
| `example.openapi.input` | The input cannot be sent; the message names a missing required parameter or body, or an undeclared field. |
| `example.openapi.server-origin` | The request would leave the supplied `serverOrigin`. |
| `example.openapi.status` | The API returned a status the operation does not declare; the message gives the number. |
| `example.openapi.media` | The response content type is not a declared media type the provider decodes. |
| `example.openapi.malformed` | The response body is not well-formed JSON, or not UTF-8 text. |
| `example.openapi.http` | The exchange did not complete: no connection, an incomplete body or headers, or a content coding. |
| `example.openapi.unsupported`, `example.openapi.callbacks`, `example.openapi.limit` | The operation, its security or the generated result is outside what the provider represents. |
