# Changelog

All notable changes to `ob` will be documented in this file.

Section conventions (Added / Changed / Fixed / Removed) follow
[Keep a Changelog](https://keepachangelog.com/); versions follow
[Semantic Versioning](https://semver.org/). The next release accumulates
under a `(working draft)` heading, which gains its date when the release
is tagged.

## 0.2.0 (working draft)

This is the canonical Rust implementation of `ob`, built on the maintained
Rust SDK (pinned by git revision). The Go 0.2 working draft was never released
and is not kept.

The entries below include earlier drafts. For current kind names, run
`ob kind`. See [the migration guide](docs/migrating-from-0.1.md) before
reusing a binding. JSONata is now a standalone kind.

Use `ob provider add`, `list` and `remove` for local registrations. Scripts
using the earlier draft spelling need to change. Existing registration IDs,
saved copies and preferences still work. Version 1 reports keep their field
names. The OBI from `ob describe` also shows the operations ob consumes.
These uses alone do not add commands or authorize a provider.

### Added

- A sign-in that is stored for a file stays in use when the file changes. If a
  source has other data, such as a new title in its description, `ob` compares how
  that source uses each stored sign-in now with how it did before. It does not use
  one that calls would send to another server or in an address, or that people get
  at another place, and says why. Before, any change of a source asked for the
  sign-in again. `ob help sign-ins` has the rules.
- `ob get <address> [<file>]` saves the OBI that a service publishes, or one at
  its own address, exactly as it was served. It names the file after the address
  where no name is given, and says how many operations the document has, which
  servers they call and which programs they start, as far as the document tells.
  An existing file stays unless `--force` is given, and `ob` then first says what
  changes in it, in the words of `ob merge --dry-run`. A failed fetch leaves no
  file. `-F json` gives the same as a report.
- A file can be the first word of `ob`, and its operations are then commands:
  `ob tasks.obi.json list-tasks --status open` is the call `ob invoke
  tasks.obi.json listTasks --input '{"status":"open"}'`, with the same output,
  exit status and stored sign-in. `ob tasks.obi.json` lists the commands. Nothing
  is saved for it. A word with a dot or a slash is a file, on Windows also one with
  a backslash or a drive, so a file never hides a command. Tab completes the
  commands and options of the file. An address works in the same way, as in `ob
  https://api.example.com list-tasks`: `ob` fetches the document for each command
  line, and Tab fetches nothing. `ob help commands` has the rules.
- `ob shortcut add tasks ./tasks.obi.json` lets a word stand for a file or an
  address. `ob tasks list-tasks` is then, from any folder, the call `ob
  tasks.obi.json list-tasks`: the same request, output, exit status and stored
  sign-in. `ob` saves the word and the full path or address, and nothing of the
  document. The word also works wherever a command reads an interface, such as
  `ob validate tasks`, where no file in the folder has that name. A command that
  changes a document names the file. A command that `ob` suggests has the word in
  place of an address, whose query can hold a secret. `ob get` takes a shortcut to an address. A shortcut never hides a command of `ob`, and `add`
  refuses a word that stands for something else. When the file is missing, `ob`
  names the path and calls nothing. `ob shortcut remove` removes the word alone.
- `ob describe ./tasks.obi.json` prints an OBI of the commands that a file has in
  `ob`, for scripts and other programs. Save it and call it with `ob invoke`. It
  also takes a shortcut to a file. It names each operation that it leaves out and
  the reason, also where none remains and it ends with status 2. A file that is
  missing or that `ob` cannot read is named with the reason (status 2), and so is
  one that does not conform (status 3).
  The saved OBI holds the full path of the file and reads the file again at each
  call. So it follows later edits, not a shortcut that moves, and a call fails
  when the file is gone. An address is refused. Without a file, `ob describe`
  describes 22 of its own commands. It omits `ob context set` and calls nothing.
- A later version of `ob` can add a command with a word that is already your
  shortcut. `ob` then runs neither (status 2), names what the shortcut stands for
  and says how to give it another word. The file path or the address still works,
  and so does the help of the command.
- `ob list` shows the interfaces in this folder, and every shortcut with the file
  or address it stands for. `ob list <folder>` shows that folder alone. It looks at
  `.json` files, decides by the member `openbindings`, and lists one that breaks a
  rule as invalid. It contacts no address, calls nothing, and opens no pipe and no
  file that a service such as iCloud keeps online. `-F json` gives the same for programs.
- `local.operation-graph.r1` (a preview) makes one operation out of others of the
  same document. The binding's data names the steps and the edges between them,
  and `ob invoke` calls it like any other operation. A command generated
  from that operation can call it too.
  Before the first step `ob` looks through every step, also those of a graph
  within the graph, and refuses the call where a sign-in is missing, a limit is
  passed or a call would receive more values than it takes. Other cases show
  only during the run. Each node is an object naming one `operation`.
  Bare strings and the old graph member `each` are refused.
  A node's `inputValueDistribution` defaults to `corresponding`. Values from
  one call go into one call of the receiving step, and those of different
  calls go into different calls. A step that two others lead to can run
  twice. `independent` gives each arriving value its own call, even while the
  producer is still running. `shared` puts all values
  into one call, and `ob validate --kinds` warns where branches meet in such a step that
  takes one value. `ob` names the steps that can run more than once before the first
  one. A run makes at most 10,000 calls. A call asks once about all programs that the
  steps would start. No call is made again after a failure, and the end says which steps
  completed and which may have acted. Where a kind does not say how many values a step takes or gives, they are
  held back until a call has ended, and `ob` names the step before the first one. A
  step whose sign-in was rejected asks at most once more, never after the graph has
  stopped, and the end names it.
- A sign-in stored for an OBI, in a file or at a URL, goes out only for the calls that
  it was given for. If the name you call is new, or its binding is new or not what it was,
  `ob invoke` shows what the call does now, with all that the binding fixes, and what
  it did before, asks, and remembers the yes for this call. A value of more than 2,000
  characters is cut, and `ob` then says so and how to read it whole. Without a
  terminal it stops with status 3 before it calls anything, also with `--yes`, and
  `--preflight` says that the question would come. A graph asks before its first step,
  and compares all its steps if one of them would send a sign-in. A sign-in in
  `--context` needs no such question. With `ob context set`
  the sign-in counts for the OBI as it is now, and `ob` says which calls are not what
  they were for the sign-in before. For a file, `ob` also asks where an OpenAPI
  description in it says something else of the call that can change what is sent. An
  answer at a terminal no longer replaces a sign-in that was stored since the call
  began. For a sign-in that an earlier `ob` stored, `ob`
  asks once about each call. `ob help sign-ins` has the details.
- [Getting started](docs/getting-started.md) goes from a source build to a call
  to a practice API. [Moving from ob 0.1 to 0.2](docs/migrating-from-0.1.md)
  covers what 0.2 does with 0.1 files, and how to run both and go back.
- From an address `ob` starts no program and calls nothing on this computer or in a
  private network, since somebody else can change the interface there between two
  calls. Only the host and port that handed out the JSON are excepted. The rule is
  about the address that `ob` connects to, and holds for each step of a graph, after
  a redirect, and for the places where the interface says to sign in. Where a proxy
  would look up the name, `ob` cannot see the address and refuses. The refusal
  (status 3) names the `ob get` command that saves a file, for which `ob` makes such
  calls. A program or an address in a URL is refused before the call, and before the
  first step of a graph. A name that leads inside is refused when `ob` connects, and
  the names of a graph's steps are also looked up before its first step.
  `ob show` and `ob validate` warn of such calls. No option turns this off. It
  replaces the question before a program of an OBI from a URL ran. When `ob` reads a
  document, it also follows no redirect from outside to such an address. If a
  proxy would look up the destination, a redirect from outside must keep the
  same host and port. You can give the destination directly to `ob get`.
- `ob invoke` can run a command-line tool on this computer, through the preview
  kind `local.usage-7.7.r2`, whose source holds a Usage 7.7 file. An OBI from a
  file or standard input runs its program without a question. From an address `ob`
  starts none. `--preflight` shows what would run. A tool that
  writes JSON Lines gives one output per line while it runs. Where the tool is
  this very `ob`, some of its commands run inside it, with the same result and
  no second process (`ob help programs`). [Calling a command-line program with
  ob](docs/command-line-programs.md) shows how to write a document for one.
  `ob source add --from` takes the Usage file as it is.
- `ob invoke` and `ob source pull` can use an MCP server through the preview
  kind `local.mcp.r1`. A source holds its address, or the command and the
  arguments of a program. `ob source pull` offers the server's tools as
  operations, and reads no resources or prompts. `ob` speaks the revisions
  2025-11-25 and 2026-07-28, over Streamable HTTP and with a program over its
  standard input and output. It passes no question of a server on to a person or
  a model and does not sign in yet. Where a server wants that, `ob` says what to
  give it from context, such as a token that you have. An entry of `env` or
  `headers` names a member of the context, or is a fixed value, such as
  `{"value": "debug"}`, which everyone who can read the document can read. A login
  belongs in context. Before `ob` asks about a program, it shows the fixed
  variables with their values, and `--preflight` has them in `fixedVariables`. Of
  the variables from context, both have only the names. `ob` masks the values that
  context gave in what it says of an error, also where a server repeats them in
  the error's data. A redirect to another origin is not followed, and `ob` names
  that origin. A program starts for each call and each pull and ends with it.
  Before a pull starts one, `ob` asks. From an address it starts none.
  `--preflight` names in `addedVariables` what the program gets from context. A
  pull waits at most 30 seconds for the whole answer to each of its questions.
- `local.json-literal.r1` (a preview) answers with a fixed value. The source has no
  data, and the data of the binding is the answer: one JSON value, `null` and `[]`
  included. A call contacts nothing and ignores its input: `ob` does not open
  `--input`, so a wrong file name does not stop it.
- A failed call that was answered with a status, such as 500, says that it may
  have taken effect where the JSON report says so.
- `local.openapi-3.2.r5`, the preview kind a 3.2 description selects, gives one output value per record of a successful 2xx NDJSON, JSON Lines or JSON text sequence response (`+json-seq` included), as each arrives. The value is the record itself, an array only when the record is one. A complete `application/json` array is one value, and a failed exchange can follow earlier outputs. ob has no option that combines records. Combine the printed values yourself if you want one result. A refresh refuses to move a 3.2 source to another edition until `--kind` names one. See [docs/openapi-3.2-r4.md](docs/openapi-3.2-r4.md).
- A binding of a Swagger 2.0, OpenAPI 3.0 or 3.1 operation can give one output value for each
  record of a JSON Lines, NDJSON or JSON text sequence response, or for each
  event of a `text/event-stream` one, as it arrives. Set `responseRecords` to
  `true` and name the type in `responseMedia`. `"output": "$json(data)"` gives
  the JSON in an event's text. A pull that adds such a binding says how. Without
  `responseRecords`, the whole response stays one value.
- Swagger 2.0 forms and files can be sent, URL-encoded or as
  `multipart/form-data` as the description says. Each field is a member of the
  operation's input, and a file is given as Base64. Bodies of other types than
  JSON, such as XML, can be sent too. Where a description lists several types and
  settles none, a pull writes no `media` and says which types the binding can name.
- An operation that holds a `$ref`, which OpenAPI does not define there, can be
  called with what it declares itself. A pull, `ob invoke --preflight` and each
  call say first that what is behind the `$ref` is left out.
- A call that fails after a redirect says that the earlier request was already
  sent.
- A `multipart/form-data` upload can carry the file's own name. The
  binding's input map takes it from the operation's input, as in
  `"filename": {"file": "fileName"}`. A pull that adds a binding says so for each
  file. Without a name, a call sends what it sent before.
- The limits of 32 MiB and 1,000,000 JSON values hold for each record or event of
  a response read one by one, no longer for the whole stream. A stream that
  stays open is no longer cut off for its total size, nor for its time: the 30
  seconds that `ob` waits without `--timeout` count until the status and headers
  of the response are there. A service that begins to answer and then hangs keeps
  the call open. So does one that answers in full without stating a length and
  never reads the rest of the upload. `--timeout` still limits the whole call.
- OpenAPI 3.2 lets a `querystring` parameter supply the whole query.
  A URL-encoded form can share the query with fixed pairs and a query API
  key under the ordinary rules for those pairs. Other supported media
  types supply a single value. For example, `ob` percent-encodes JSON or
  plain text once. For already encoded text, set `"querystringEncoded": true`
  in the binding. A single value, including JSON null, leaves no room for
  fixed pairs or query API keys. Omit an optional value to leave the query
  available. If a chosen credential cannot be used, `ob` asks for another
  choice or refuses the call.
- OpenAPI 3.2 requests can send modeled Link headers and bodies, and a named
  multipart field can contain a URL form or positional `multipart/mixed` parts.
  A part without a media type gets the default for its value. A field of a
  whole-query form can contain a form. Text beyond US-ASCII in such an inner
  part names `charset=utf-8`. Content nested deeper than that is not sent.
- An OpenAPI 3.2 body of `multipart/mixed`, `multipart/related` or another
  `multipart` type is given as an array, one item for each part, a file in
  Base64. `multipart/form-data` takes an array too, which keeps the order of the
  fields and lets a name repeat. `partMedia` and `filename` then count the parts
  from `"0"`, and `"*"` stands for the rest. `partHeaders` in the binding's input
  map gives the headers that the description declares for a part, and a pull
  names them.
- An OpenAPI 3.2 request can send JSON Lines, NDJSON, a JSON text sequence or an
  event stream. The input is one array with an item for each record or event. A
  call used to be refused.
- Swagger 2.0 arrays inside arrays can be sent, each joined with its own
  `collectionFormat`. One such parameter used to keep the whole operation out.
- A path, query, header or cookie parameter with a `content` type other than JSON
  can be sent, as text or, for a type that is not text, from Base64.
- A refused call says `the call was not sent`, or `the program was not run`,
  where `ob` knows it. A call that was cancelled, or that could not reach its
  service, uses the same words. A sign-in before it can have sent requests.
- OpenAPI 3.2 whole-query forms keep their field constraints through
  pull and update. A shared field name must use a media type accepted
  by both the query and the body.

- With a local OpenAPI description, `ob source add` can embed supported
  references supplied through `--resource URI=FILE`. Record the base URI
  with `--location` and supply the files again when refreshing the source.

- OpenAPI and Usage bindings use native placement. Embedded expressions
  from earlier drafts are invalid. Review the binding before changing its
  kind. Use a separate operation for computation, with its own checks,
  permissions and possible failures.

- `ob invoke` no longer checks operation inputs or outputs against schemas.
  It sends inputs in order, prints outputs without validation warnings or
  frame annotations and does not require resources for an unused schema.
  Use `ob validate --operation` with `--input` or `--output` to assess values
  explicitly. A binding can still reject a request during adaptation.
- Invoke sends a header parameter named `Cookie`. Messages mask its value whole.
- Invoke compresses a text, JSON or form body when you set a declared
  `Content-Encoding` parameter to `gzip`.
- Pull offers operations with parameters under `*/*` or `text/*`, and invoke sends
  their values as text.
- API-key parameters take their value from input or saved context. In `invoke`,
  ob masks the keys in messages, request reports and failed responses. A result is printed as the service sent it.
- `ob validate --kinds` warns of declared input members that the member map of
  an OpenAPI or command-line binding does not use. A binding may use a part of
  the input, so the warning fails nothing. Pull and invocation take such a
  binding, and a call ignores the members it does not use. `ob invoke`, also with
  `--preflight`, names those it was given in a warning, with the member that a
  misspelled one may mean.
- Add, pull, check and invoke OpenAPI 3.2 descriptions with `local.openapi-3.2.r5`.

- Invoke reports the evaluator's reason and schema pointer when an invalid
  regular expression leaves a value undefined. Its JSON error includes the
  same evidence in `problems`.

- Source checks repeat the reason and remedy for an omitted optional request
  body. Invoke explains the omission when a caller supplies that body.

- When ob stops a redirect, it names the reason, the preceding response's
  status and both origins. An attempt to resend a body distinguishes a
  missing terminal confirmation, a decline and closed terminal input.

- Source adding help points to the shared document limits.

- Pull offers a shared context choice when preflight finds it preserves working bindings of the source. It lists commands for up to ten bindings that still need context, counts the rest and points to the JSON report.

- The built-in OpenAPI kinds propose binding changes and the schemas they need when separating contracts from different sources. Pull applies them through the ordinary proposal path.

- A selective pull shows addition notices only for selected bindings. JSON retains the notices on every offer.

- When a prefixed pull cannot predict an exact total, its hint counts the reported binding additions and named operation conflicts.

- When a reported rename candidate was omitted, pull names the candidate, the omission reason and any conflicting entry.

- A replacement scopes server changes to the affected operations and reports a stored location dropped when replacing from a file or standard input. File refresh and bundle commands request a missing location when the description uses it for relative servers or references.

- Source add names a missing destination directory and tells the user to create it.

- With -F json, end of input at the replacement question ends standard error with a JSON refusal and the --replace hint.

- An invalid JSON string escape in a source description names the escape, stops at the closing quote and gives the line and column of its opening backslash.

- Replacement previews and writes name the first ten bindings that need context after a stored record is removed, count the rest and show how to supply it.

- Pull checks judge schema reach and contests using stored bindings. A preview identifies an offered binding that would reuse a contested operation.

- Source add suggests ob init when its destination document is missing and its parent directory exists.

- Description reads offer a file or a next step for an unreachable service, a deadline and unsuccessful statuses. A 429 or 5xx shows the masked, bounded Retry-After value when present.

- When a description read cannot reach its proxy, the hint names the proxy's host and port. When the proxy asks for sign-in (407), ob suggests fetching the description with a tool that can sign in.

- Without --binding, invoke selects the only callable binding and explains why the others were passed over.

- When the only binding of a supported kind fails its kind's check and the other binding has an unsupported kind, invoke reports ERR_BINDING_NOT_FOUND (exit 2). Previously it selected the supported binding and reported ERR_REFUSED (exit 3).

- When an omitted Operation Object refers to another file, pull suggests a publisher’s bundled copy once per source and gives the command to add it.

- After a writing pull, a shared context challenge gives the source-wide command once. A choice that can be stored per operation also gives the first operation as an example.

- For a single binding that needs a choice, a writing pull now prints the source-wide context command followed by the per-operation example. Previously it printed only the command with --operation.

- Invoke offers other callable bindings when the connection closed before a response, no output was emitted and the call could not have taken effect.

- Invoke keeps the limit identifier in diagnostic.limit and drops its separate detail line. For the response value bound it suggests asking for a smaller response.

- Credential challenges name stored schemes the operation does not declare. Their JSON lists them in diagnostic.credentialSchemes.undeclared.

- At equal depth, a failing union alternative whose fixed member matches the value ranks ahead of alternatives with fewer problems.

- At a terminal, invoke warns before the first context question when exactly one other document holds the entry’s context.

- When you store a browser sign-in, ob keeps a refresh token from an HTTPS token endpoint if it fits the credential record. When a 401 rejects the stored access token before any redirect, ob checks the renewed token and retries once. A concurrent caller can reuse the replacement for the exact token it sent. If a rotated refresh token would make the record too large, ob warns and retries with the new access token alone. A failed or interrupted renewal warns when its refresh token is removed. Context list shows when a renewal token is kept.

- Invoke and preflight show the credential origins as an indented detail before the terminal context question and on the unmet challenge. When input ends at the question, the origins appear only before the question. Invoke also renders the redirected 401 and content negotiation facts as escaped details. Their JSON fields are in the kind diagnostic. An error carrying a delegate call omits the carrier's text-only facts along with its diagnostic.

- OpenAPI calls and description reads name unremoved response codings and the codings ob removes. An HTTP 406 names the Accept and Accept-Encoding values the request sent. When a binding maps a redirected 406, text shows this note on its own line after the redirect.

- A final 401 after a credentialed request redirects to another origin reports that the final request carried no credential.

- A missing OpenAPI credential supplied for another origin names the scheme, its configured origins and the origin the request needs.

- When a range-only multipart member needs a concrete media choice, source pull explains how to author the binding, check its proposed input and output, and apply it.

- A malformed JSON response points to the service for correction and explains how the content label governs decoding.

- Withheld output gives the embedded check, fresh comparison and edit-and-keep route as three commands under one hint.

- When a source description cannot be parsed, source add suggests correcting the file or a local copy. An empty response points back to the URL.

- A pull key-conflict hint counts remaining operations when the report identifies them and explains how to preview and select prefixed additions.

- When a replacement removes stored context, the removal and keep hint precede a count of the affected bindings. JSON lists each binding and its command. After a run that wrote, that count and the count of new bindings needing context end with the commands that supply it, since running again reports no change.

- Source add takes a stored source's kind and data from `--from FILE#/sources/KEY`. Merge help and source-conflict hints give this command.

- When terminal input ends at a question, ob names the options that supply its answer. At the body-resend question, ob offers terminal confirmation, refreshing the source, or setting the new base URL in context.

- When a binding times out before emitting a value and no attempt could have made a change, invoke offers the other available bindings.

- Before a context challenge on a copy, a warning names the other document when it alone holds stored context for the entry.

- An unknown operation name can suggest keys and aliases that start with it when no near spelling matches.

- Invocation help explains when a failed call may have taken effect.

- `ob source add --replace --check` exits 1 when the source would change. Use `-q` for the exit status alone.

- OpenAPI pull explains when it reads a wildcard success response as JSON. On `--check`, one heading per source counts the affected bindings and lists them under the adapter's messages. JSON includes the notice on each binding.

- Document admission refusals point to the limits. When reading a source description, ob also explains how to reduce it.

- OpenAPI context challenges report why context is needed in diagnostic.reason.

- OpenAPI invoke failures include the binding's method in diagnostic.method when known, even before a request is sent.

- Before an unsafe OpenAPI call with no stored or supplied context, ob prints the request method and the description's server origin.

- The sending notice for an unsafe OpenAPI call names the other document when exactly one still holds the source entry and has context stored for it.

- Invoke failures in JSON name the selected binding's source.

- Stopped OpenAPI redirects name the next step for a credential-origin stop or a Location the service needs to correct.

- A service can answer in full before it has read the whole request. `ob invoke`
  then waits for the rest of the request to be sent. If the `--timeout`
  deadline passes first, the call finishes with the response it already holds
  and its usual exit code. A redirect still pending at the deadline is not
  followed, and the error names the request and its next step.

- OpenAPI transport failures and in-flight deadlines give a next step for the request method. A deadline also names --timeout.

- OpenAPI help shows how to select the top-level servers from the embedded description.

- `ob invoke -F json` reports an unexpected empty OpenAPI success in a versioned note on standard error.

- The OpenAPI kinds explain a 403 Bearer challenge with
  `error="insufficient_scope"` and name the operation's declared scopes for
  the selected alternative.

- The OpenAPI kinds name the status when a successful call yields no value
  and its empty response is unexpected for that status.

- For a binding with an `output` expression, `ob invoke` can report that the
  answer had content but the call gave no output value. A filter can leave
  everything out or a stream can carry only keepalives. The notice names
  the binding and, in a graph, the step. It leaves
  a successful call's exit status at 0. Nothing is said where the
  operation has `"output": false`, or no `output` and the expression is `()`. A graph
  also passes on what its steps say of an empty response.
- A graph says which binding a step uses when `ob` passed over another one, and why,
  before the first step and with `--preflight`, as a call of that operation does.

- Invoke's JSON error report carries the challenge, whether supplied context
  was rejected, candidate bindings and a
  suggested name when available. The OpenAPI diagnostic identifies the request
  deadline, the content's media type and the schemes of rejected credentials.

- `ob validate --kinds` warns at each OpenAPI output map entry that names a
  header the response view always omits. The warning preserves the binding's
  verdict.

- Pull and `--check` show the source's notices for each existing entry in
  text and JSON. The built-in OpenAPI kinds report when the source marks a
  binding's operation deprecated.

- `ob source pull --check` passes an unassessed binding with a note when
  its puller reports `judgedPartsCurrent: true`. A reason code alone gives
  no assurance.

- `ob invoke -F json` ends standard error with a versioned error object on
  failure. Built-in OpenAPI kinds report their refusal class, limit, client
  cause and masked response details when available. Output values and frames
  keep their existing form.

- CI replays OpenAPI journeys against local recording services on Linux,
  macOS and Windows. The suite checks the CLI reports, requests and stored
  credential isolation. Set `OB_JOURNEYS_BIN` to replay a pinned binary.
- `--prefix <prefix>` on `ob source pull <obi> <key>` and on
  `ob source add --pull` stores a per-source key prefix for later pulls and
  checks. A pull that sets one names exactly one source. A conflict between two
  sources with the same prefix names both sources.
- Commands on the rule that ob does what needs OpenBindings and you edit the
  file. Later ones have entries of their own above:
  - documents: `ob init`; `ob show <obi> [<part>]`, a document or one part of
    it; `ob validate`, conformance to OBI-01 to OBI-16 with located findings,
    and with `--kinds` and `--examples` the kind data and examples, or with
    `--operation` values against an operation's schemas, and with `--at` an
    OBI at a JSON Pointer inside a file, located in the file; `ob compat`, under
    the OB-2020-12 comparison profile, against a shared contract or for a
    dependency; `ob merge`; `ob bundle`; and `ob fmt`, with the RFC 8785
    canonical form;
  - sources: `ob source add` and `ob source pull`, through the Kind Descriptor
    and the Source Puller, with `pull --check` as a CI gate;
  - using a service: `ob invoke`, through the Operation Invoker and a binding,
    with `--frames`, `--preflight` and `--timeout`; and `ob context set`,
    `list` and `remove`, keeping what calls need beyond their input outside
    the document, in the system's credential store where there is one;
  - this installation: `ob kind [<kind>]`, which also names the provider ob
    would use for each job, and `ob delegate add`, `list` and `remove`;
  - `ob completion` for Bash, Zsh, Fish and PowerShell.
- The built-in kinds `local.openapi-3.1.r4` and `local.openapi-3.0.r4`, for
  OpenAPI 3.1 and 3.0 descriptions and the HTTP APIs they describe, previews
  under private names; `ob source add --from` reads a description from a
  file, standard input or a URL and adds it under the kind its edition
  selects.
- Commands that read a document take a path, standard input or a URL, an origin
  read at its well-known path. `ob describe` takes only a local file.
- Help: every page, the root help and topics such as `ob help documents`, which
  `ob help` lists; `-h` prints a summary cut from the page. `ob --version` names
  the OpenBindings release and revision the build applies.
- `-F json` reports for scripts and agents, with report schemas under
  `schemas/reports/`.
- A fixed hint for each command an earlier draft had, naming its replacement.
  The 0.1 commands `operation exec`, `create`, `sync`, `info` and `format` get
  one too. The refusal of a 0.1 document gives the commands that make a new one,
  and a delegate OBI that is missing or from 0.1 no longer suggests `ob init`.
- Required Rust CI on Linux, macOS, and Windows, including an optimized build
  and executable smoke checks.
- Windows support. An edit replaces a document by one rename, which handles
  open on the document do not stop, under a lock that only another ob meets,
  and the new file takes the document's access list. The context store and
  delegate registrations must be their owner's alone as OpenSSH for Windows
  judges a private key: owned by the user, SYSTEM or the Administrators group,
  granting nobody else anything; ob makes them the user's alone, and names
  the `icacls` command that repairs one. A message shows a Windows path's
  backslashes as they are, and a suggested command is quoted for PowerShell;
  `fmt --canonical`'s refusal of several documents gives each one's command
  on its own line, with no POSIX loop.

### Changed

- `ob merge` asks which bindings may serve an operation that you already have. The
  same name and the same schemas do not show that two operations do the same job.
  A binding that would be new there is refused (status 3) until you name it with
  `--attach <binding>`, once for each. One that differs from yours under the same
  key needs `--theirs` as well. `--ours` leaves both out, and `--no-bindings`
  leaves out all bindings. `--theirs` alone allows only a newer version of a
  binding, as below. Where the operation
  conflicts too, the hint has `--theirs` with each `--attach` that it needs. In
  JSON, a conflict has the keys of those bindings in `attach`.
  An operation that is new to your document brings its bindings as before. If one
  of them takes the key of your binding for another operation with `--theirs`, a
  warning names an operation that has no binding after that.
- `ob merge` warns about a graph that comes without an operation that one of its
  steps names, or whose step names an operation that you already had and that is
  not the same. The warning names the graph, the step and the operation. It also says
  when `ob` cannot read the graph. It does not look at dependencies, at graphs within
  the graph or at schemas behind a `$ref`. The merge goes on and changes neither.
- `ob merge FILE NEWER --theirs` takes a publisher's newer version, also where a
  source has other data. With `--dry-run` it first shows in plain words what changes
  for each call: the route, server, program, inputs, outputs and stored sign-in. It
  asks for `--attach` for each binding only where the calls could go to another
  server or program, and the refusal then has the whole command. Operations that only
  your file has stay. With `--operation` it does not replace a source that other
  operations use.
- `ob merge --ours` no longer refuses a source with other data where your bindings
  stay as they are.
- Where both documents have a source of the same name for another service, `ob merge`
  no longer suggests replacing yours, which could send your bindings to that
  service. It says how to rename the source in a copy of the incoming document.
- A 401 for a document or a description asks for sign-in, also where the
  answer names no way to sign in. A 403 for a document refuses access, also where
  it names one, and the hint says that a sign-in may be needed. In JSON reports
  the `reason` is `sign-in` for the first and `http-status` for the second.
- Stored context and delegate registrations carry a version. A record written by a newer `ob` is left as it is: a command that needs it refuses, a listing names it in a warning, and neither tells you to remove it. The other records keep working. `ob context remove` and `ob delegate remove` still remove one you name.
- One `ob source pull` has a fixed limit on all the comparing it does, however
  many changes its sources offer, and the same on every machine. Only very
  large documents with many changes come near it. One comparison keeps its own
  limit. A pull that reaches either says which, names each operation whose
  compatibility it did not assess (`reason` in JSON is `pull-work-limit` or
  `comparison-work-limit`), leaves those output changes to `--apply=<entry>`,
  and exits 4 unless something else failed. `ob source add --pull` ends with
  the exit status its pull gives. It gave 0.
- `ob validate` has one fixed limit on the work of checking all the values of
  a document against their schemas, the same on every machine. The values share
  it equally. The largest real descriptions we measured stay far below it. Each
  value the limit stopped gets no verdict. `--examples` and `--operation`
  with values then exit 4. The plain check warns how many example values have
  no verdict and leaves `failingExampleValues` out of its report. The document's
  own conclusion never rested on its examples and stays as it is.
- Comparing a schema that names another several times, at many levels, takes
  time in step with the schemas and not with the paths through them. A small
  document of 40 such levels gets its verdict, where it reached the limit
  before.
- `ob source pull --check` reports every discrepancy on each run. Old `kept`
  and `keptSchemas` fields in a source's `x-ob-pull` stay in the document as
  author data. ob reads only the entry names in them, never a digest, and
  keeps no state of its own about them. Plain `--apply` refuses, writing
  nothing, only when a proposal it would take changes a named entry or what
  that entry relies on. A field that is not an object of names is uncertain
  and refuses every proposal it may cover. For a source the run does not
  pull, ob cannot see what a kept binding's data refers to and guards only
  the binding and its operation. The refusal names each proposal. Add
  `--apply=<entry>` for each one you accept. Other writes go ahead.

- A response with more than 1,000,000 JSON values, or nested more than 128 levels
  deep, ends a call to an OpenAPI operation with the code
  `openbindings.openapi.response`. It was `ERR_EXECUTION_FAILED`. The exit status
  stays 1.

- A binding must name `media` where a patch document type, such as
  `application/json-patch+json`, stands beside another declared type, under any
  method. In OpenAPI 3.2 a QUERY and a method under `additionalOperations`
  follow the rule for PATCH. A stored binding of such an operation is refused,
  before any request, until it names `media`: `ob` used to send one of the
  types, such as JSON Patch for a POST that also declares `text/plain`, or JSON
  for a sole `*/*` under QUERY. Pull offers no binding for a required body of
  this kind and explains the choice. A refresh that opens or changes the type
  of a body names the binding under every method but GET and HEAD. See
  [docs/patch-media.md](docs/patch-media.md).

- A Swagger 2.0 operation that declares `http` and `https` is called over
  `https`. `ob` used to ask which one. `server.url` in context names the other.
- A Swagger 2.0 response declared as `type: file` is Base64, whatever type the
  service sends. It could come back as JSON or text. The next pull reports a
  binding of such an operation as changed.
- An empty Swagger 2.0 array under `collectionFormat: multi` is refused, since
  nothing sent would tell it from an absent parameter. The next pull reports a
  binding with such an array as changed. A single value for an array parameter
  goes as an array of that one item. It was refused.
- A string body under a sole `*/*` in Swagger 2.0 needs `media` in the binding for
  every method, not only POST, PUT and PATCH.

- In OpenAPI 3.2, a string or a number is refused for a sequence of records, a list
  of parts or a form inside another, unless the description declares a coding for
  it, such as `contentEncoding: base64`. `ob` used to send it as it was, or the
  bytes that it stood for. Give the array or the object.
- In OpenAPI 3.2, a list field of a form body or a whole query is refused where the
  schemas of an item have no type in common, such as `items` with `type: integer`
  and a `oneOf` of `type: boolean`. With some values of `contentType` it used to be
  sent: under `text/plain`, `{"h":["a"]}` went out as `?h=a`.
- What a schema says of `items` beside an alternative that is no array no longer
  decides how a form or a query is written. With `anyOf` of
  `{"type":"string","items":{"contentEncoding":"base64"}}` and `{"type":"array"}`,
  an item in a multipart form goes as `text/plain` now, and no longer as
  `application/octet-stream` marked as Base64.
- An empty value for a Swagger 2.0 path parameter is refused also where the
  parameter is only a part of its segment, as in `/files/{id}.json`.
- In an OpenAPI 3.2 form, an `anyOf` or `oneOf` with an entry that states no type
  declares neither a coding nor what an item looks like. With `anyOf` of
  `{"type":"string","contentEncoding":"base64"}` and `{"maxLength":9}`, a string went
  out marked as Base64. Now its media type alone decides: `text/plain` sends it as
  text, and `application/octet-stream` sends the bytes that it stands for. Without a
  declared type, such a multipart field counts as `application/octet-stream`. A string
  that is not Base64 is then refused before anything is sent. Fields that were refused
  only for what such a keyword holds are sent.
- A form field in OpenAPI 3.2 whose schema refers back to itself no longer ends the
  whole pull. Where an entry of `anyOf` or `oneOf` does so and states no type, the pull
  leaves out the body, or the operation where the body is required, and says so. A call
  with such a body is refused.
- In OpenAPI 3.2, `deepObject` takes an object alone. `querystringPartMedia` in
  the binding, and no longer `partMedia`, chooses the type of a whole query's
  member whose `contentType` is a list or range. A pull writes it where the
  description lists a concrete type. `Accept` names `text/event-stream` wherever
  a response declares it.
- A line break in a text value of an OpenAPI request now follows the version of
  the description. In OpenAPI 3.2 a text parameter in the query is sent as given,
  a line feed as `%0A`. It went as `%0D%0A`. In a URL-encoded body of OpenAPI 3.0
  and 3.1 a line break goes as `%0D%0A` also where the binding has an
  `arrayFormat` for the body. It went as given.
- A Swagger 2.0 `host` that is no host with an optional port is named as the
  fault, and `server.baseUrl` in context replaces it. A required `Accept` header
  parameter that a call leaves out is sent as the types the operation produces,
  and a pull makes its input member optional. The call was refused.

- The built-in OpenAPI kinds follow one rule for a PATCH body's media type in Swagger 2.0 and OpenAPI 3.0, 3.1 and 3.2. Where the description leaves the body open, the binding names the type in `media`. This covers a sole `*/*` or `application/*` without an established format, JSON Patch beside `text/plain`, and JSON Patch beside JSON Merge Patch. Pull writes no binding for such an operation and explains the choice. A call that supplies the body without a choice, or with a type a refresh withdrew, is refused before any request. A refresh keeps the chosen type. When it withdraws the type of a required body, the refresh, `ob validate --kinds` and preflight each report the binding. For an optional body, `ob source pull --check` reports the binding, which still works for calls that leave the body out. An omitted optional body is sent without `Content-Type`. A binding that relied on a wildcard body read as JSON needs `"media": "application/json"`. See [docs/patch-media.md](docs/patch-media.md).

- The OpenAPI previews now interpret typed empty responses by media type.
  Empty text and binary data give `""`. Empty JSON fails decoding even if
  the operation declares no output schema. An empty 3.2 JSON text sequence
  in a 2xx response gives no value. A binding can use `"output": "()"` to discard a readable
  success. The CLI skips the missing-content note for discarded typed values.
- Form inspection follows supported declared dialects across OpenAPI versions.
  Unsupported interpretations and ambiguous anchors affect the operations
  that depend on them. OpenAPI 3.2 paths preserve parameter names containing
  `?` or `#`.

- Ordinary validation now uses the same 16 OpenBindings rules as
  `--native`. Nonempty names and repeated aliases for a single
  operation are valid. Local fragments work by default. Missing resources
  can leave validation undetermined (exit 4). Use `--native` for
  explicit registrations and detailed reports. Format 1 keeps its shape.
- HTTP discovery, source edits and merges refuse unsupported native
  references instead of treating the authored occurrences as direct values.

- OpenAPI pull shows possible renames and explains how to confirm a move.
  A kept, unassessed mapping can need a new review when the service changes
  the mapped schema. Existing observations can need one review on upgrade.

- `ob validate` reads each OpenAPI source once, however many bindings use it. Validating the stable Microsoft Graph OBI, with 11,422 bindings, takes 1.5 seconds instead of 17.

- OpenAPI calls send more of what descriptions declare. ob supplies a required
  `Accept-Encoding` or `Content-Length`. Null items in a list or object are left
  out where its style leaves them out. A query API key goes with a 3.2
  whole-query form. Form fields named only by a pattern are sent. Parameters that
  send the same name are all sent. A form may have more than 128 fields.
- A server URL without a host, such as `/{v}/api`, is refused before anything is
  sent when a variable's value puts `.`, `..` or a second leading slash into its
  path.
- Messages of the OpenAPI kinds name the declaration at fault in more cases: an
  absent additional method, a Path Item reference that is cyclic or not a string,
  a malformed `servers` list, and a form member whose type the binding must
  choose. Pull's notices tell a person to change something only where a declared
  part needs it. A call through a binding whose path is gone exits 2 for an
  additional method, as it does for other methods.
- `ob invoke` refuses `--input` arguments that hold no JSON value, such as an empty pipe for `-` or an empty `@file`, with exit 2 before any request, prompt or sign-in, and before it reads `--context -`. Leave `--input` out to call with no input.

- ob admits documents, schemas and checked OpenAPI source entries up to 72 MiB and 3,000,000 JSON values. This fits the stable Microsoft Graph description and its pulled OBI. Schema inspection accepts up to 140,000 schemas and subschemas.

- Messages from the OpenAPI kinds are shorter. Each says what is wrong and where, names the value or key at fault and gives one next step. Where every declared server is of another protocol, that step is to supply `server.baseUrl` in context.

- Pull and invoke use the round 12 OpenAPI adapter and client. Refusals identify usable media, malformed header names, undefined security requirements and the exact credential to correct. Source add points to the indentation tab in YAML.

- Pull and invoke use the round 10 OpenAPI adapter and client. Pull reports
  proved server and form schema defects as exclusions, offers multipart bodies
  that can omit an optional range-only part, and matches more existing schemas
  and rename candidates. An authored binding can use a caller's base URL
  when the declared servers are unusable.

- An OpenAPI response cut short after its status arrives reports `response-body-incomplete` in `diagnostic.clientCause.reason`. The hint explains what repeating the original method means. An invalid gzip body gives the same method advice and asks the service to correct a repeated failure.

- When the service sends an undeclared media type, invoke gives `openbindings.openapi.response-media-undeclared`. It explains how to re-add a corrected description and apply the binding proposal if needed.

- Ending terminal input at an invoke context question returns `CONTEXT_REQUIRED` with the challenge, the kind's reason and the command for the source. The exit status is 3.

- Source pull shows a service base URL example and the storage command once per source that warns of a missing scheme. The hint lists the members of a stored object to carry forward. Bindings whose requirements change on replacement share one counted line when the same command supplies their context.

- Source pull prints notices under added bindings. Its JSON report carries `added[].notices`, including deprecation on the first pull.

- The updated OpenAPI kinds offer server templates with replaceable unsendable defaults, identify the variables at invocation and quote malformed boolean fields. Pull and invoke give more precise declaration, media, style and refusal diagnostics. Reading malformed YAML names the unexpected character at its location.

- The built-in OpenAPI kinds use the adapter from openapi#59. An empty response with a content coding follows the ordinary empty-body rules, including when the binding maps a failure status. An unmapped failure reports an empty diagnostic excerpt of length zero.

- Invoke masks sent parameter values inside the adapter’s marked values and throughout unstructured client diagnostics. The initial request origin, proxy, negotiation defaults and recognized client failure labels remain readable when a parameter matches them. Origins taken from redirects mask echoed values. A credential is masked wherever a value repeats it, however short it is, and not inside `ob`'s own fixed words.

- Source pull groups omitted targets by status, code and rule. When the sentences differ, each distinct explanation gets a place under the heading before repeated targets fill the text display limit. In those groups, text counts unlabelled items that share a sentence.

- A corrupt gzip response names the invalid stream and its Content-Encoding without listing the supported codings. The kind diagnostic sets `invalidGzip` and reports the received coding.

- OpenAPI calls advertise `gzip, identity` and decode gzip and x-gzip responses. The 32 MiB limit applies to the wire body and each decoded layer.

- The built-in OpenAPI kinds use the panel 11 adapter, client and SDK (openapi#57 and #58, openapi-client#111 and #112, sdk#140). Pull can offer an operation with an optional parameter that declares neither schema nor content and explains why its input leaves the parameter out.

- Freshly pulled OpenAPI operations take request content in `payload` (previously `body`). Pull writes `"body": "payload"` in the binding's input map. Pull keeps an existing `"body": "body"` map as authored, so callers of that saved operation still pass `body`.

- The built-in kinds use the adapter from openapi#56 and the SDK from sdk#139, which updates the SDK's `serde_json` lock to 1.0.157.

- When an OpenAPI source adds a success media type with the same output and reading, `ob source pull --check` reports a matching `responseMedia` selector as stale. Apply the proposal to accept both media types or keep it to preserve the narrower binding.

- The built-in OpenAPI kinds use the round 8 adapter and client (openapi#53, #54 and #55, openapi-client#110). The client preserves literal JSON object members with `serde_json` 1.0.157.

- Text dry runs print the summary before the diff.
- Source add lays out every kind's data before checking it and applies the document admission limits when placing the checked entry.

- The built-in OpenAPI kinds adopt the round 7 adapter and client (openapi#51 and #52, openapi-client#109). Invocation and preflight prepare the selected operation. Pull still checks the full description.

- Source commands look up the stored context record before hashing the source data. Checking a large embedded description skips that hash when there is no record for the document and source.

- OpenAPI pull judges text bodies as strings, preserves multipart media choices across unambiguous member renames, and reuses existing operation mappings and schema names when it can identify their new targets.

- OpenAPI pull explains which optional parameters and form members their styles cannot send. A refusal for a nested value names the member or item and, where applicable, how to send the rest.

- OpenAPI pull names ignored response keys, empty success statuses whose output comes from the default response, and a sole loopback server declared by a description with a remote origin.

- An OpenAPI response media mismatch says whether the description declares the type the service sent, and whether to correct the binding or the description.

- The built-in OpenAPI kinds include the round 6 SDK, adapter and client fixes
  (sdk#138, openapi#49 and #50, and openapi-client#108). Pull judges authored
  request media and explains its choice among successful response media. A single
  OA31-025 warning lists excluded webhooks by name, with the usual text
  limit. The JSON report keeps every named omission. Relative OAuth and
  OpenID Connect endpoints resolve against the elected API server. Invoke's
  JSON diagnostic gives the reason for malformed JSON and a response media
  mismatch.

- Pull leaves `responseMedia` unset when one response offers several types
  with the same projected output and reading. A broader authored selector
  can match a declared type when their shared parameters agree. Keys
  derived from a path use underscores between words separated by dots.
  Keys taken from an operationId keep their dots. A shared schema reference
  stays identifiable when another branch of the output was inlined.

- Withheld OpenAPI output names the embedded comparison, the live comparison and how to keep an adapted binding.
- Invoke offers transport recovery hints when a request receives no usable response, response content fails, context names a refused destination, or the context store is busy.
- Invoke saves an approved terminal answer after an attempt uses it or ends without a fresh challenge. Preflight still saves immediately.
- Browser sign-in offers the last successful public OAuth client ID for the same authorization endpoint and token server origin.
- Invoke and preflight distinguish missing context from rejected values, say how to store a choice for one operation or for every one, and clarify what `--yes` approves.

- Source refresh hints include `--keep-context` when the kind can carry an existing context record safely.
- A redirect warning names the recorded source location and how it is used for refreshes and any relative servers.
- Source help explains how to check a bundled description in CI.
- Pull hints distinguish a named apply from applying additions, group passing sources in one hint, and count affected bindings in grouped warnings.

- The `ob show` overview includes the first line of each operation's
  description when it fits beside the operation.
- `ob source add --from URL` accepts `--location`. Without it, ob records
  the URL that served the description after redirects. Replacement previews
  name kind changes and server changes the built-in OpenAPI kinds can compare.
- Source help shows a CI drift check and explains partial pull reports and
  which changes to a relied-on operation plain `--apply` holds.
- The context help explains how a stored choice and an explicit choice apply.

- Browser sign-in uses the command in `BROWSER`. A `%s` argument placeholder
  takes the URL. Without one, ob appends the URL. If the command fails, ob
  uses the platform opener.

- The built-in OpenAPI kinds take the panel 7 adapter changes (openapi#47
  and #48). A binding can choose a multipart member's media type with
  `partMedia` where the description lists several, and pull writes the first
  concrete one with a notice naming the others. An optional `Accept-Encoding`
  or `Content-Length` header parameter no longer excludes
  its operation. Pull leaves it out of the input. Pull notices also name
  the declared parameters an
  authored member map leaves out and say why a `Set-Cookie` response header
  never reaches the output.
- The built-in OpenAPI kinds take the round 5 adapter and client fixes
  (openapi#46, openapi-client#106 and #107). Pull writes `responseMedia` for
  every binding whose output comes from one concrete media type, so an existing
  binding gets a proposal adding it, and a response in another media type is
  refused naming both. A name clash under OA31-098 is
  `openbindings.openapi.security-alternative-unusable` in any location. Pull
  leaves an optional array `deepObject` parameter out of the input.
- A connection that could not be made names its cause where the client can
  tell: a refused connection, a failed DNS lookup or a failed TLS handshake.
  Each sends nothing. Under `ob invoke -F json` the diagnostic's
  `clientCause.reason` is `connection-refused`, `dns-resolution` or
  `tls-establishment`, and otherwise `connection-or-tls`.
  `clientCause.message` takes the adapter's wording of the client's cause.
- A YAML description with a tab in a line's indentation is refused saying
  so, at that line, rather than as text that is neither JSON nor valid YAML.
- The built-in OpenAPI 3.0 kind matches a binding's media to a structured-suffix
  key, such as `application/vnd.corpus+json` to `application/*+json`, as the
  3.1 kind does (adapter openapi#45).
- The credentials topic is now `ob help openapi`. It also covers server
  choices, redirects, request limits and diagnostics for the built-in kinds.
- The root, invoke and validate help show how to give getTask a task ID.
- `ob source add --from`, `ob show`, `ob validate` and `--data` use the
  built-in kinds to recognise a source description. When no kind recognises
  a document, `--from` says so.
- Pull groups losses with one code and different messages under the
  heading supplied by the built-in kind, or the code for a delegate.
  Only the provider that produced a finding explains its details.

- OpenAPI pull selects a success media type for a 3.0 operation with several
  representations. For a sole wildcard that admits JSON, it selects JSON
  when every contributing schema has a qualifying non-string type.
- Pull translates a singular schema `example` into `examples`. It keeps
  read-only properties optional in 3.1 request schemas. When a parameter
  moves to a single free slot and the mapping still works, the proposal
  preserves the authored input member or constant.
- An embedded OpenAPI 3.1 description can use a relative schema identifier
  without a source location. Pull excludes a required form target whose
  declared representations all require a form and admit no object (OA31-073).
- When a value check cannot reach an external schema, ob names the URI
  the evaluator could not reach.
- `ob compat` and `ob merge` report `reference-cycle` as the issue when
  a schema comparison stops at the reference that closes a cycle.
- Source replacement and applied pull proposals report which bindings newly
  need context according to preflight, with the operation and context command.
  Dry runs include the comparison, and `contextChanges` carries it in JSON.
  Refresh skips bindings whose calls a delegate carries, since delegates
  acquire their own context. For built-in kinds, ob compares preflights
  only when the invoker declares that preflight sends nothing.
- `ob help documents` describes certificate trust on Linux, macOS and Windows.
- When a redirect would resend a request body to another origin, the refusal
  and `ob help invoking` explain how a script can address the new origin.
- The rename hint and `ob help obi` explain how keeping an alias affects pull.
- `--prune` requires an exhaustive pull with no implementation-unsupported
  omission and none of an operation whose declaration is at fault, whatever its
  name: an unmatched binding may have moved to what the pull could not read. An
  operation that is declared as it should be, but that the kind cannot call, does
  not count, and a pull that leaves it out no longer asks to correct it. An
  unassessed entry stays in place while unmatched bindings can be removed.
- A prune report names each operation that lost its last binding, in text and
  in JSON. `ob help obi` shows how to remove one and check its references.

- `ob compat`, `ob merge` and OpenAPI source pulls recognize identical
  recursive schemas through guarded cycles, including renamed definitions.
  A changed recursive schema can still give no verdict where the cycle closes.
- Comparisons reuse a recursive schema whose cycles close inside it instead
  of normalizing it again for each path that reaches it. Documents that
  reference such schemas from many places no longer exhaust the comparison
  limits.
- `ob source pull --check` passes a matching whole external OpenAPI output
  with a note naming the reference. Its contents remain unassessed.
- Rename the bundling and source pull help topics to `bundling` and
  `pulling-sources`.
- Correct help for compatibility, context, source pulls, and JSON reports.
  Keep help text within 80 columns.
- Clarify that a kept binding fails its check when the source proposes
  something different, including after an upgrade changes the proposal.
- Explain the plain HTTP rules for OAuth 2.0, OpenID Connect, API keys,
  and Basic credentials in `ob help openapi`.
- Keep command help under 100 lines and link to topics for detailed
  rules, limits and reports. Update the OpenAPI call and context examples
  for the built-in kinds.
- `ob source pull --check` passes an OpenAPI binding with a note when the
  puller finds that only members it cannot judge differ. The report still
  lists the binding as unassessed with its reason.
- Check original OpenAPI description bytes for plain YAML merge keys before
  embedding them.
- Apply OpenBindings revision `d5649f2` and the 0.1 delegate interfaces.
  Framed invocation names the binding on the first frame and lists candidates
  on ambiguous selection. Source delegates return challenges and check rejections
  as answers. OpenAPI pulls follow references to renamed schemas.
- Rust replaces Go as the maintained source on `release/0.2`. The released Go
  CLI remains at the `v0.1.0` tag; the unreleased Go 0.2 work is not kept.
- Current documentation describes the Rust preview. Existing release history
  remains historical and does not establish this preview's capabilities.
- Stored context names the source entry it was stored for by a SHA-256
  digest of the entry's kind and data, the data taken as the JSON value it
  is, instead of holding the data itself. A description a source embeds is
  no longer copied into the system's credential store. A record written by
  an earlier build of this working draft holds no digest, so it matches no
  entry: no call uses it, `ob context list` marks it stale, and storing
  context for its source replaces it.
- A context challenge is asked for value by value, at any depth: a value its
  schema fixes (a const, an enum of one value, or an exact set of names) is
  supplied without asking; titled alternatives are a menu, and a lone one is
  taken without one; several allowed values of a member are a menu; and a
  value is typed without echo wherever its schema, or one within or around
  it, marks it writeOnly or with the oauth2 annotation, which offers a
  sign-in at any depth. What ob cannot walk, such as alternatives only some
  of which have a title, is asked for whole, without echo.
- An answer is added to what the call carries, and to what is stored, as its
  challenge's schema describes it: an object the schema describes member by
  member and leaves open is added to member by member, so credentials for
  another origin or scheme are kept, and any other member, such as one the
  schema closes, is replaced whole. The storing summary says a member added
  to that way was updated.
- A challenge that what ob holds for the source answers completely, with
  what the schema fixes, is answered without asking, with or without a
  terminal, and nothing is offered for storing; at a terminal ob asks only
  for what is left. Held values that answer several alternatives are not
  chosen between, and an answer an attempt of the call already carried is
  not sent again unasked.
- After a challenge, the next attempt carries only the answer, with what ob
  holds reused into it, not everything stored for the source; a person's
  answer is still added to what is stored.
- After a server rejects the credentials a request carried, ob reuses
  exactly those no more: it answers with another alternative whose
  credentials it holds, or asks for them alone. It says the server rejected
  credentials only when the request carried some. A built-in kind's record
  of a call's requests says where the call's context held each credential.
- A reader of standard output that goes away early, such as `grep -q`,
  leaves a command's answer as its exit status: a non-conformant document,
  an incompatible comparison or drift found still exits 1, and a call
  whose output went unread exits 1. It is still said nowhere.
- At a terminal, ob asks for context at most three times in one call, and
  an empty answer to a required value is asked for again once, then ends
  the call with `CONTEXT_REQUIRED`; nothing from it is sent or stored.
- A retry after a challenge ob answers from what it holds sends the input
  values read from `--input @FILE` or `-` again, as it does at a terminal.
  ob keeps them in a temporary file that only its user can read, which
  has no name another process could open and goes when ob ends.
- ob answers a challenge unasked only where the answer keeps every value
  the caller gave, or the kind names what it replaced: a `server.url` that
  names no declared server is refused with why, not replaced.
- Hints never repeat an inline `--input` value, which they give as a
  placeholder, and keep `--no-input`. Every URL ob shows, and `ob validate
  -F json`'s `document`, leaves out userinfo, query and fragment, and a
  credential echoed in Base64 or Base64url is masked.
- A call a built-in OpenAPI kind ends on a status the binding does not map
  says what happened, such as `https://api.test answered with status 404;
  the call did not succeed (openbindings.openapi.status)`, and no longer
  that the call may have taken effect. Its exit status is unchanged.
- What ob shows of a response's content also masks every value of eight
  characters or more that the call sent in a header, cookie or query
  parameter, as sent and as decoded, such as a key a description declares
  as a header parameter; body values are shown as the server echoed them.
- A choice a person makes among an operation's alternatives, the security
  alternative or server a built-in OpenAPI kind elects per call, is stored
  where that person says, in the one question that stores the answer: for
  every operation of the API, or for this one alone. A choice for one
  operation never serves another. ob never replaces an election `--context`
  gives: one the operation does not offer stops the call with the
  challenge (exit 3), and the warning that ob replaced it is gone.
- `ob context list` shows the names in each stored object at every depth,
  such as origins and scheme names, and the choices stored for each
  operation, masking only values; `-F json` adds `choices`. When a
  document has nothing stored for a source and one stale record for the
  same entry is kept under another path, as moving the document leaves
  it, `ob invoke` at a terminal offers to move that record, its choices
  included.
- A login name in a stored choice that the API description does not declare is
  not shown, since it can be a key stored in the wrong place. This holds for
  `ob context list`, the review of an update and the replacement of a source.
- `ob source add --replace` that keeps a replaced source's stored context,
  with `--keep-context` or a yes at a terminal, keeps what the new entry uses
  as before, the choices stored for its operations included.
- `ob context set --operation <name>` stores the choices for one operation,
  by its key or an alias, such as the server a built-in OpenAPI kind calls
  it on, and `ob context remove --operation <name>` removes them; the
  source's object stays. An object with any other member, such as a
  credential, is refused (exit 2), as is a name that identifies no
  operation bound to the source.
- `ob context set --all-operations` stores a choice, such as the login a
  built-in OpenAPI kind uses, for every operation of a source and keeps the
  credentials stored there. A choice stored for one operation still wins
  there, and the summary names that operation.
- `--apply=` with an empty value is a usage error, distinct from `--apply`.
- `ob source add --replace` keeps a source's `x-` extensions and a
  description its author wrote, across a change of kind too, and says when
  `--keep-context` is set aside for a change of kind.
- A bare group such as `ob source`, and an unknown command, are errors with
  a next step; grouped short switches such as `-qh` work as their parts.
- `ob source pull --check` fails on a conflict only when it meets what the
  pulled source's bindings reach: an operation one of them realizes, its
  input or output, or a schema such an operation reaches. A conflict over
  anything else is an offer the document never took and fails nothing; its
  row says it is outside what the document binds, and the closing line
  counts it apart.
- `ob source pull`, and its `--dry-run`, of a source whose data holds a copy
  of a description and the location it came from, ends with a hint giving
  the `ob source add --from <location> --replace --pull` that takes the
  description at that location now: the pull reads the copy.
- `ob source pull --apply=<entry>` and `--prune` leave offered additions
  for a plain pull or an explicit `--add`. An applied proposal still brings
  what it needs, including referenced schemas.
- A refusal that names a place in the description, the binding or the input
  quotes it, as in `the item at "/q/0"`.
- `ob` now uses the SDK at `8ae66caf` and the OpenAPI adapter at `f3952af6`.
- A pull from OpenAPI 3.1 or 3.2 keeps `required` and other tests inside `oneOf`,
  `anyOf`, `not`, `if` and `contains`. A schema can then need one version for input
  and one for output, so some OBIs get more schemas. A header named `Content-Type`
  that a 3.x response declares is ignored, as OpenAPI says. For an OBI that you
  pulled before, `ob source pull --check` can show proposals although the API is the
  same. Some proposals that were called breaking are now called dangerous.
- A pull now keeps the schema of a parameter whose `content` is text, such as
  `text/plain`, when the schema allows a number or a boolean but no string. Before, it
  offered the parameter without a schema. Where the schema allows none of the three,
  the notice now asks to check the service's text format first, and no longer says to
  correct the description.
- When a whole query for a binding with `querystringEncoded` holds a `%` that starts
  no escape, or a character that is not escaped, the message has other words. It adds
  that the binding may need a review if no encoding fits the operation.
- When a response takes more redirects than `ob` follows, the message says that this
  is `ob`'s limit and names the rule `OA31-112`. In `-F json`, the `remedy` in the
  diagnostic is now `implementationLimit` with the target `limits.redirects`, and no
  longer `ruledLimit` with `OA31-113`. The limit is still 20.
- With `ob invoke --frames`, `input_closed` comes before every output that follows
  the end of the input. It can be the first frame, and then has the `binding` member
  that the first output had. A call that ends before the frame is written has none,
  as before.

### Fixed

- `--timeout`, Ctrl-C and `SIGTERM` end `ob invoke` also while nobody reads its output,
  as with `| less`. Before, `ob` stayed until the reader ended.
- The error frame of `ob invoke --frames` carries what the call needs also where the
  document has native references. Before, `CONTEXT_REQUIRED` came without it.
- A pull names the identifier over which an offered item and the document conflict.
- If `ob invoke --frames` cannot write `input_closed` and nothing has gone out, it says
  that the call was not sent and exits 2.
- `ob` says `about to send` before a request, not `sending`, and says why a binding with
  native references cannot be called through a delegate.
- A command that gave up on a delegate ends. Before, it still waited for the lookup of
  the delegate's name.
- A graph takes a series from an OpenAPI call for certain only where no other success is
  possible: `default`, `responseRecords` and `failure` now count as the kinds say. A
  known input can reveal a conflict before the first step.
- With `ob invoke --timeout`, a step of a graph waits for an answer as long as a direct call
  does. Before, `ob` gave up on it after 30 seconds.
- A step of a graph whose MCP server never got the call counts as one without effect, also
  where the graph is stopped while the session opens. Before, it may have acted.
- A graph begins no further step once `ob` knows that a step has failed or that the input
  has broken off. Before, one could begin while a value still waited for a slow step.
- A step of a graph takes a value of more than 32 MiB from an earlier step. Before, the
  graph ended with an error about an `--input` that nobody had given.
- What `ob` says before a call about the steps of a graph, and what `ob context set`
  offers, follows the provider that makes the call, not one that comes first for a pull.
- An error about a security scheme that is not well formed names the place where the
  description declares it, also in Swagger 2.0 and for a requirement that an
  operation inherits.
- Query API key names can contain spaces. For example, `api key` travels as
  `api%20key`. If a fixed pair in the path supplies a declared query
  parameter of the same name as the key, the pair supplies the key too.
  A stored credential stays out of the request. Without the matching
  parameter, the pair conflicts with that key. The JSON remedy for the
  collision is `ruledLimit` with the target `OA31-098`.
- A graph stops as soon as a second value reaches a step that takes one. Before, `ob`
  could still read more input or begin another step, and could then name the wrong
  cause. A step that is already at work with all of its input is left to end.
- The same holds where a step takes no more values, or where more than 256 MiB of
  values would wait. Before, `ob` cut off the step that gave the value, or
  everything at work in a graph within, such as a payment. `ob` waits up to 30
  seconds for the steps at work, and then counts what is left as one that may have
  acted.
- A stopped graph no longer waits 30 seconds for a step that has ended already.
- A graph that failed is reported with the code `openbindings.operation-graph.failed`,
  the name in the rules of the kind. It was `local.operation-graph.r1.failed`.
- For the kinds that `ob` has itself, `ob invoke` tells three things apart that it
  said alike. Data that the kind's schema refuses is named as that, with the place.
  Of data that the schema accepts and this `ob` cannot use, `ob` says so. A kind that
  `ob` does not know is named as unknown to it. Before, it said "satisfies its kind's
  schema" without having asked the schema, also of data that `ob validate --kinds`
  refused. A binding of a delegate's kind goes to the delegate, as before.
- `ob validate --kinds` says what is wrong with the data of a Usage binding in the
  words of the kind, such as "failure must be a list of exit statuses above 0 or a
  JSONata expression", and names the member. Before, it could say "a form with no
  required member or a form with no required member". Where a kind has no words of its
  own, the forms are named by their type and description.
- `ob validate --kinds` accepts a list of names as `command` of a Usage binding, as
  the kind defines it and `ob invoke` runs it.
- `ob source pull` finds an entry whose key holds a slash or a tilde when it names
  the sources that pull with the same prefix, and no longer names such an entry a
  second time beside the item that meets it.
- An option that a command takes, given before the command's name, is no longer
  called unknown. `ob` says that options follow the command and shows where.
- `ob invoke` says that a call was not sent only when it knows. A call that gave an
  output value, or whose kind does not tell `ob` what it sends, may have taken
  effect. `ob` then says so, and does not advise to run it again. The OpenAPI and
  Usage kinds tell `ob` of each request and program before it goes out.
- `ob invoke` no longer exits 2, which says that the call was not sent, where the
  request was sent and `ob` then could not store the login a person gave. It
  exits 1 and says whether the call may have taken effect. A call that failed
  keeps its own error, and the login that was not stored is a warning.
- In OpenAPI 3.2, an empty line in an NDJSON response is skipped instead of
  ending the call, and `failure` gets the events of an error's event stream as
  one array.
- A JSON response is accepted when its `charset` is not the one that
  `responseMedia` names, or when it names none. JSON is read as UTF-8 either way.
- `ob invoke` follows a redirect that returns to the API's own origin with the
  query key the service wrote into its `Location`. It used to stop there. `ob`
  still adds no credential itself once a call has left that origin.
- A browser sign-in keeps its renewal token when the call asks another question
  before it uses the answer. `ob` stored the access token without it.
- The help of `ob invoke --preflight` says that each command reads a URL again.
- Before `ob` runs the program of an interface registered from a URL, it also says
  when the program gets all of `ob`'s environment variables.
- `ob` stops reading the Usage files of a document after 12 billion steps in
  all, and says so. That takes seconds, and the largest published files
  together need less than half. A file that it did not read can still be called
  alone, and a merge or a copied source names the sources of such files, since
  their programs can run without another question too.
- More of what others write cannot pass for `ob`'s own words at a terminal. A
  long line in the question before a program goes on in marked rows, U+FEFF and
  U+2060 to U+2064 are escaped, and a crash is too. Browser sign-in says when
  the token server is another host than the sign-in page.
- `ob source pull` no longer proposes to remove or replace a request `media`
  the description stopped declaring, or that ties between declared types, on
  a DELETE, OPTIONS, QUERY or additional method. As for POST, PUT and PATCH,
  it reports the binding as unassessed with reason
  `openbindings.openapi.media-unmatched` and keeps it as written. While the
  body is optional, `--check` gives no verdict for it (exit 4) instead of
  reporting drift (exit 1).
- A command whose standard error cannot be written, such as when its reader
  went away, keeps its exit status and its result. A failure no longer exits 0.

- OpenAPI pull preserves established schema names for newly offered inputs
  and outputs when the correspondence is unambiguous. An unrelated update
  no longer makes a retained recursive schema look stale.

- Invoke and preflight refuse a stored security choice the operation does
  not offer, also one stored for the whole source, and say so, including in
  JSON. No other login takes its place, even where only one is left and its
  credential is stored: `ob` asks or stops, and sends nothing. Where none is
  needed, the call goes on without a login only if nothing is stored for
  another one that the operation offers. Giving another
  login's credential at a terminal chooses that login, for the operation or for
  the source, as the person says.
- A pull that could not read every place under an OpenAPI description's
  `paths` no longer counts as complete, so `--prune` keeps the bindings of the
  operations it may have missed and says which place to correct.
- In a mapping expression, `$$` is the whole input for an empty array too. An
  OpenAPI `output` expression that reads an event can call `$json(text)`.
- Where an OpenAPI operation or path writes an empty `servers` list, the review
  of an update and the check of a stored server choice now take the servers that
  a call goes to, those of the next level. Before, they took the server `/`.
- An operation whose OAuth sign-in the description does not state as it should can
  be bound and called with a token from elsewhere. `ob source pull` and the
  question for the token name the place and what is wrong there. Without a token
  nothing is sent. The review of an update says that `ob` cannot tell every place
  to sign in, and does not use a stored token where that part changed. The same
  holds for an OpenID Connect login without its address.
- A `Content-Type` header parameter of a Swagger 2.0 operation is filled from the
  type of the body, also where it is required. Another value for it beside a body
  is refused. Without a body it is sent as given.
- A required parameter that shares its field with a login, such as an API key in
  the query, chooses no login and takes no credential of another login than the
  chosen one. Give its value in the input, or choose the login that fills it.
  Without either, `ob` sends nothing and names the parameter. It does not call the
  one login that could fill it the missing one. The review of an update no longer
  says that such a call goes on without a login. Where a call is refused although
  the context chooses a login, and the operation has no such login, `ob` names it.
- `ob invoke` that stops for want of context names its `--preflight` command only
  where that gives the same challenge, and with the `--context` that the call had.
  A preflight does not know the input, so it could find nothing missing.
- When the document of a login's scheme is missing, a call asks which login to
  use, for every OpenAPI 3 edition, also where only one can be used. It was
  refused.
- Input that ends in an error cancels the call. Only its proper end finishes it.
- Holding a credential does not choose between logins. Where an operation
  offers several and nobody chose, ob asks, or stops with the challenge
  (exit 3). The error names the operation, each login and whether ob has its
  credential, and gives the commands that store a choice. Where only one login
  is left, such as the chosen one, it names that one, with the command that
  stores its credential. When a service rejects a login, ob never sends another one it
  holds credentials for, whether the choice was stored for the operation or
  for the whole source.
- Browser sign-in and renewal refuse unsupported OAuth token types. Bearer
  works in any letter case. An omitted type still means Bearer.

- When a service rejects an anonymous request, ob keeps a choice of no credentials stored for that operation. It sends one request and returns the challenge with the command that replaces the choice. At a terminal it asks before using a stored credential in its place. The same holds for a choice stored for the whole source.

- What a person chooses at ob's menu after a rejection governs the rest of the call. When the service rejects those credentials too, ob asks for them again or returns the challenge. It no longer sends the credentials of another alternative.

- Invoke names the destination of a read, as it does for a write, when the context stored for the source was for an earlier version of the source entry.

- Source pull and its check say how to point an unmatched binding at its new target, before any command that prunes, when the report names no rename candidate. They leave the advice out when the pull offers no target the binding could use and a target was left out or could not be read.

- A pull proposal warns when it drops an author's `format` because the old and
  new explicit types have no non-null type in common. Changes to `contentEncoding`
  and `contentMediaType` follow the source.
- Commands that require conformance report the first validation finding and count the other findings. An invalid version shows its finding first. URL read refusals distinguish an access denial from a sign-in challenge, tell callers to check their access after a denial and retain the read evidence in JSON. Source repair hints carry an explicit `--location`.

- Replacement checks and previews point to a dry-run pull of the proposed source. Hints for applying proposals tell callers to write that source first. Pull warns when pruning a binding discards authored fields while adding a binding for the same operation.

- The piped document overview includes operation descriptions. An invoke lookup gives the keys and HTTP targets for a split OpenAPI operation ID, and names unread Path Items. Text shows ten split keys and ten unread Path Items at most, with the respective counts left. JSON lists all of them.

- Retry-After advice asks callers to check a possibly effective call before resending it. Media mismatch advice leads with a usable JSON selector for the held input. Caller deadline reports include the phase, time allowance and any observed HTTP status. The report schemas describe that evidence and Retry-After on URL reads.

- Kind validation and invoke mask query values in resource remedies shown in text. JSON resource identifiers keep the exact URI. Source repair commands carry the source's recorded location.

- Invoke gives a named source pull command when the refusal offers a string input proposal that the source can supply.

- Source resource lists show query names and mask every nonempty value. They count distinct resource URIs and group equal labels. Pull reports and keep records use the adapter's exact data.

- Merge recovery preserves --ours and explains when --theirs applies to every remaining conflict after copying the source data.

- Named source pull writes scope grouped loss warnings to what they select. JSON still contains every row's findings.

- Source pull help explains which exit statuses depend on an exhaustive inventory, with an unmatched row as the example.

- Source pull counts hidden resources and omission rows in overflow and points to notices on hidden current rows. An unmatched keep points to retargeting the binding first.

- Source replacement uses consistent server URL spelling and preserves authored server templates.

- A kept credential warning lists each offered canonical origin once and names the context member to review.

- Source replacement advice keeps the recorded location and asks for a bundle with the files ob needs.

- Redirect failures pair the last sent request with its own origin and status, report an unsent redirect destination separately, and list earlier requests in order. Credential echoes in redirect hosts are masked regardless of case.

- A redirected 401 identifies the hop that dropped a credential and gives a direct address without its query. An explicitly anonymous request refused after a redirect names the credentialed alternatives available for the final origin.

- Binding selection keeps each failing candidate in order, gives each location once, and locates an absent method at the method member. Browser sign-in includes the metadata URL when discovered OAuth endpoints cannot be used.

- An explicit anonymous election answered with 401 names the service refusal and any credentialed alternatives supplied in context.

- A redirected 401 names the final request and the redirect that dropped its credential. Redirected setup failures retain the earlier requests. The redirect ceiling gives one repair hint.

- Sign-in metadata errors identify the URL when ob cannot read the response as JSON.

- A response media repair uses the recorded description location and preserves stored context when replacing the source.

- When no binding can be called, invocation reports each candidate's cause and how to proceed.

- Invoke repairs a rejected stored operation choice with an operation-scoped context command.

- A response over the body byte limit names ob's fixed bound and suggests asking for a smaller response.

- Withheld-output hints name the consuming schema site and use a schema keep only when the source reports that schema.

- Context listing reserves more space for member names, and context replacement counts a removed subtree once.

- A false property schema uses the same keyword in text and JSON. Invoke identifies an operation the embedded source omitted and points to the source check.

- Binding selection, invoke, kind validation and source replacement report the adapter's cause and remedy for unavailable OpenAPI operations. Description findings name their declaration, and unread Path Items name their resource with its query. Source replacement tells the user how to correct or supply the description.

- Invoke gives replay advice once the service has corrected an invalid gzip response and uses the adapter's omission advice for an optional form body. A kept failure map says what the keep records.

- OpenAPI pull and invoke distinguish unread Path Items from absent targets and report remedies for incompatible form media and invalid security declarations. Pull honors selected multipart part media, recommends keeping bindings with unjudged failure mappings, and omits empty query maps when moving their last slot.

- OpenAPI pull identifies unchecked schema constraints and discloses a wildcard response media choice that already selects JSON.

- An OpenAPI response with invalid gzip points to the service in text and JSON. An unsupported content coding still points to the implementation.

- When a description correction offers no binding proposal, invoke explains how to check and edit the binding's responseMedia selector.

- When source add leaves a binding unusable, it shows the kind's explanation and points to the affected member.

- Invoke and kind validation carry the rule, binding member and remedy for invalid OpenAPI binding data and expressions. Kind validation JSON includes the kind’s reason code.

- Invocation shows the fixed JSON response value bound and reserves the JSON request field for a dispatched request.

- Invocation masks credentials echoed in URL and form encodings. Ordinary sent values are masked in the first request's value spans and throughout redirect targets.

- Output help explains how to distinguish rejected context from a preparation refusal.

- An unknown operation name can suggest a unique suffix of an operation key.

- Piped context lists have more room for member names while terminal and configured widths continue to govern.

- Source pull shows capped resource and omission lists, gives one bundle command and names the missing files the publisher can supply. A prune refusal gives the exact command for the complete JSON check report and keeps other applicable remedies.

- Source add and source pull failures under -F json use the shared command error report, including usage errors, replacement refusals and a lost concurrent edit.

- Source previews and writes display server templates with their authored braces and variable names, including variables in the host.

- Description reads keep ERR_DOCUMENT_UNREADABLE for denied access and give sign-in advice based on every challenge in the response.

- Refresh and bundle advice names the additions --pull writes and shows how to review and write named entries.

- Replacement reports distinguish context that was removed from newly required context.

- Grouped omissions give the repair on its own line and label representative locations.

- Deprecation notices follow the displayed binding rows. Named writes count the selected edits and what is left.

- Pull names the edit that can bring a document back within the fixed schema node limit.

- OpenAPI help explains when a default response participates in the common-output check.

- Unmapped OpenAPI statuses point to the service response. For a 401 after a
  redirect dropped credentials, ob shows the adapter's step once. For a Bearer
  403 reporting insufficient scope after a credential was sent, ob also shows
  how to supply context for one call or store it. JSON includes the remedy.
- An invocation deadline or signal during OpenAPI connection setup reports
  that the connection was still being set up and the call was not sent when no
  request could have been written. Earlier requests still count for the
  effect report and the advice on whether to repeat the call.

- Refusals and partial results identify the affected document, source,
  binding, credential or value. Where ob can identify a recovery step, it
  prints it on a hint line. Size and work limits identify the work they stop.
  OpenAPI refusals name the affected member or resource, and a pull that
  omits an operation declared in another file names that file.

- A refused terminal answer reports that it was not stored. The repair for an unsendable stored credential names the members to carry forward.

- Invoke reports a context store failure after a complete frame on standard error and keeps one terminal frame on standard output.

- Context set counts a removed top-level member once.

- When a service rejects credentials for a choice stored for the operation, invoke asks for their replacement at a terminal if it can ask for those credentials alone. Otherwise it returns the challenge with both context repair commands.

- Invoke reports the unsupported kinds and unusable bindings it skips in an ordered binding list and selects the first callable binding.

- An OpenAPI binding with an unusable server is callable with a valid `server.baseUrl` in the call's context. Otherwise invoke names the reason and remedy when it skips the binding or reports that none are callable.

- Invoke explains a query credential dropped by a same-origin redirect. Redirect and response negotiation details now also appear in JSON errors.

- Cross-origin redirects that need consent to resend the body give a distinct diagnostic cause and name the origin that received the request.

- Failed OAuth token exchanges show the error code and description the server returned, with credentials masked.

- Context set suggests adding a missing source and counts removed OpenAPI credentials by origin and scheme.

- Invoke lists at most three undeclared credential scheme names once, bounds long names, and formats the response JSON value limit consistently.

- Invoke with --frames ends failures with an error frame, including malformed input and invalid arguments.

- Invoke reports ERR_BINDING_NOT_FOUND (exit 2) when the operation's single binding fails the kind's check. The error gives the reason and the source comparison command.

- Invoke masks credentials from earlier attempts in later diagnostics, including the text content line and JSON details and diagnostic content.

- Invoke stores a terminal credential only after an attempt sent it. A stored credential refused before sending gets the commands to replace or remove its context.

- OpenAPI help lists the 1,000,000-value JSON response limit beside the 32 MiB body limit and describes diagnostic.limit as a bound.

- On Unix, invoke catches SIGHUP, SIGINT and SIGTERM when they have their default action. A caught SIGHUP reports ERR_CANCELLED and exits 129. An invocation started under nohup keeps ignoring SIGHUP. The invoke, invoking and exit-codes help pages list the status.

- A matching const or single-value enum breaks an anyOf branch tie, as it already does for oneOf.

- When a browser sign-in token exchange fails, ob names the token URL and cause, including an unsuccessful HTTP status, and asks for a token without echo.

- Invalid gzip responses now name the cause in the invocation error message and JSON details alongside the reported content coding.

- When a stored security choice is unavailable and the operation lacks a credential, invoke and preflight report the missing context. Replacement hints identify the stored credentials outside the challenge by name and origin and count entries beyond the display limit.

- Invoke checks each binding it offers at selection or after a failed attempt. It lists bindings the kind cannot call separately with the reason. When none can be called, invoke exits 2 with ERR_BINDING_NOT_FOUND and points to the kind or binding-data check.

- Pull shows the first ten current entries per source in text and counts the rest. JSON still lists every entry.

- Source replacement warns when kept credentials name an origin the replacement removed, taking the kept server into account.

- Kept-context warnings name the stored members to include when replacing the source context or an operation choice.

- Replacement from a file names relative schema resources and their reference sites when the schema has only a private base.

- An incomplete JSON description reports that its value ends early, with the position and file correction hint.

- For an unsupported OpenAPI operation declaration, pull and prune print its JSON Pointer when the adapter identifies it.

- When a puller cannot assess a change to a shared operation, pull names the binding to remove and gives the pull command that recreates it under its own operation. The command uses the stored prefix or asks the caller to choose one.

- A named pull addition that a source already binds under its old key identifies that binding and gives the command to pull the prefixed key after removal, with the other requested names and options.

- Pull excludes schema proposals outside their source's bindings from contests and their hints.

- OpenAPI context challenges name undeclared credential schemes for the requested origin and the schemes the operation declares. `ob context set` warns about a credential scheme that no operation of the source declares.

- `ob context list` wraps long member lists under MEMBERS at the terminal width.

- Pull gives one rename hint per unmatched binding and lists tied alternatives with one command.

- If terminal input ends at the redirect body resend question, invoke keeps the prompt error and its recovery hint.

- When a connection closes before a reply, invoke reports `connection-closed` as the client cause and gives repeat advice for the operation’s method.

- OAuth metadata and token responses use the same byte, nesting and node limits as other JSON input.

- Failed OpenID discovery names the metadata URL and HTTP status and returns to the token prompt.

- Invoke and preflight explain an unaccepted server.url when an OpenAPI operation offers several servers. At a terminal the reason appears above the server choices.

- The sending notice for an unsafe OpenAPI call names the old document path when a moved source entry has one stored record there.

- OpenAPI kind validation identifies the unusable input member map slot and gives the adapter's remedy.

- Source replacement warns when a kept OpenAPI server matched the old description and the replacement no longer offers it. The warning shows the declared URL or template.

- Source description reads accept gzip and x-gzip and bound compressed and decoded bodies to the same byte limit.

- Source add lists missing OpenAPI files and locates the references to them other than Path Items. JSON includes every such pointer.

- A location-only replacement compares absolute OpenAPI server URLs the same way with or without a description location.

- An applied proposal omits notices from before the edit on its text row.

- A pull with `--add` lists every selected binding and a capped row of its schemas before the other offers.

- A refused binding keep includes rename candidates for a confirmed missing target. For an unmatched binding in an incomplete pull it gives retarget, bundle (when applicable) and editor steps.

- A prune refusal caps its lists of missing files and unsupported omissions.

- A source check counts the bindings the pull would add. Its JSON report identifies stale schemas and conflicts outside the source's bindings in `outsideBindings`. The text reports any keep comparison for those schemas.
- Pull suggests applying a contested schema only through a source with a proposal its bindings reach. A pull and its dry run also omit the named apply hint for an outside schema.

- Replacing an OpenAPI description without declared security schemes omits the unknown context line. The JSON report still records the unknown preflight result.

- In OpenAPI 3.1.0 and 3.1.1, a form string with `format: binary` and no explicit media type or content coding defaults to `application/octet-stream`. A FastAPI multipart upload sends the decoded bytes with filename `blob`. In 3.1.2 the file field defaults to text.

- First pulls skip context preflight for new bindings when the source kind can rule out a context challenge.

- Source refresh reads the context record before hashing source data and reuses the write guard's validation. OpenAPI pull uses the adapter's missing resource list, and replacement compares inline server declarations without rebuilding the description graph.

- `source add --from` preserves a description's parse error when a URL labels it as HTML.

- Pull reports unusable bindings in its summary and in `unusableBindings` in JSON. A keep refusal gives the applicable proposal or validation command. A writing pull preserves a keep record while the kind still reports a problem with the binding.

- Require `serde_json` 1.0.157 or later in the 1.x line, and lock it there, for
  RUSTSEC-2026-0649 and RUSTSEC-2026-0650. The packages accepted 1.0.151.

- `ob validate --kinds` reports an unusable OpenAPI response media selector at the binding's `responseMedia` member and gives the OA31-105 refusal.

- A supplied OpenAPI multipart body that produces no parts now refuses the call with `cannotBeSent` before sending. The [3.0](https://github.com/openbindings/spec/blob/b1056b395365d6a663e65452f77f2e85ac6b6b7f/binding-specs/openapi-3.0/openbindings.openapi-3.0.md) and [3.2](https://github.com/openbindings/spec/blob/b1056b395365d6a663e65452f77f2e85ac6b6b7f/binding-specs/openapi-3.2/openbindings.openapi-3.2.md) kind texts both incorporate the [3.1 multipart rule](https://github.com/openbindings/spec/blob/b1056b395365d6a663e65452f77f2e85ac6b6b7f/binding-specs/openapi-3.1/openbindings.openapi-3.1.md).

- OpenAPI pull names the Path Item and missing file when it cannot read a mounted reference, including a relative reference with no recorded location.

- When an operation name is missing from a document with sources, invoke gives the pull check command after any suggested spelling.

- When a description URL serves an HTML page, `source add --from` asks for the raw description URL.

- Description ingestion gives the YAML parser’s cause for empty input, an under-indented quoted continuation, and other reported syntax errors.

- After a redirect, OpenAPI transport failures and deadlines give repeat advice for the original operation. The diagnostic still identifies the last request.

- OpenAPI binding refusals point to a source check when it can explain the problem. A security refusal at a caller-supplied HTTP base URL gives HTTPS advice for bearer tokens.

- OpenAPI description depth refusals point to the 128-level limit in `ob help openapi` and suggest reducing nesting.

- On a 401 context challenge, invoke shows WWW-Authenticate fields before the response content.

- Before an unsafe OpenAPI call, invoke names the description's server and explains when stored context belongs to an earlier version of the source entry.

- Invoke explains constant OpenAPI headers with any ASCII casing. A misspelled input member absent from the selected operation’s parameters no longer triggers a full source pull when the operation can be inspected.

- A prune refusal lists the missing description files and gives the command to add the bundle.
  Both the check and the refusal include `--keep-context` when the replacement can carry stored context.

- A partial pull names missing files even when a local OpenAPI description has no recorded location.

- A check of sources contesting one schema names the unprefixed binding to remove and the prefixed source to pull.

- Source replacement reports kind and server changes in `replacementNotes` in JSON and prints them after a writing replace.

- Pull checks and previews name kept records for bindings that are current again.

- Pull reports the preflight context count for newly added bindings, including the first pull. Replacing a description omits the per-binding unknown-context line when the kind can rule out a context challenge.

- A keep refusal for a missing target explains how to retarget the binding or prune it when eligible.

- Pull refuses to keep a binding that fails its kind check and reports the failure in `--check`.

- In earlier builds of this working draft, `ob source pull --keep` refused an
  OpenAPI binding whose selected response media matched no successful
  response and named the repair proposal. The option is now retired.

- Grouped pull warnings include a count and a sentence in the heading, including OpenAPI form members that take Base64.

- The show overview aligns operation descriptions and uses COLUMNS or the terminal width to fit them.

- Merge imports keep records for the selected bindings and preserves destination records outside the selection.
- Merge names the differing members of a binding or source in text and in the JSON conflict.
- A writing pull reports the count of keep records it cleared. A check explains how to clear each orphan.

- Pull omits the contested warning for a proposal that matches its keep record and warns again when the proposal changes.

- A source refresh counts added bindings that need context. The JSON report lists each binding and its command.

- A prefix check names the old binding to remove and gives the refresh command for its source.
- Applying an unmatched binding names the edit that keeps its public input and shows any rename candidates the puller supplied.

- A redirected OpenAPI description names the explicit location used by relative references and servers.
- Adding a split OpenAPI description warns about missing schema files, including when it replaces a bundle.

- Source add lists up to ten missing files in text and every file in JSON.

- Source add stores the HTTP client's URL for a retrieved description, including after redirects, so a default port is omitted.

- Invoke and preflight omit the stored security narrowing message when the
  operation offers only the anonymous alternative and the choice is stored
  for its source.

- Invoke keeps the masked status, authentication fields and content of a
  401 that asks for credentials. The retry hint names stored context
  members, and cancelling the re-prompt says when nothing took effect.
- Invoke reports the masked request and origin when its deadline passes
  during an OpenAPI exchange. An answered safe request does not indicate
  that the call may have taken effect.
- OpenAPI response diagnostics show masked `WWW-Authenticate` fields on every
  reported response and preserve public security choices such as Basic and Bearer.
- Invoke reports no possible effect for safe HTTP methods that lose a response
  or are interrupted. Signal reports show the masked in-flight request and origin.
- Invoke caps long masked HTTP queries in text and counts the omitted pairs.
  The JSON diagnostic keeps the full masked request.
- OpenAPI invoke and preflight refusals of class `unusable` point to the source
  check.
- Validate uses problem counts to rank union alternatives only when
  the evaluator's problem list is complete.
- Context listings put the member names last, without padding short rows
  to fit long ones. Storing OpenAPI context warns about non-canonical
  credentials keys, and invocation identifies a key it refuses.
- Context listings label member names whose URL userinfo was removed and
  show how to remove the stored record.
- Messages name a reference without the user name and the password that its
  URL holds. This concerns `ob validate`, `ob bundle`, `ob compat` and
  `ob merge`. The `uri` in a JSON report stays exact.
- Browser sign-in denials include the provider's escaped error code and
  description when given.

- Refresh hints preserve a chosen location, keep query values out of
  command examples, and tell users to re-add a local bundle from its file.
  The bundle remedy also pulls the bundled description. A missing description
  at a URL reports its response status and gives a file-based alternative.

- Invoke counts a call as dispatched when its first request leaves, not when
  it starts, so a cancellation at a credential prompt says the call was not sent.
  A deadline or binding that cancels before dispatch exits 2; Ctrl-C and
  SIGTERM keep 130 and 143.
- Invoke uses the same error headline in JSON and text. The built-in OpenAPI
  kinds explain a redirect that stops before resending a body and a connection
  that drops before a response. Rejected credentials include
  the masked request, origin, status and cross-origin redirect when available.
- An unusable OpenAPI
  member map suggests checking the binding, and an unreachable destination
  suggests setting context for the source.
- On a tie between failing `oneOf` alternatives, ob prefers a matching
  `const` or single-value `enum` property. Credential prompts preserve
  paragraph breaks and punctuation. A context dry run says “would store”.
- Source pull refuses to keep bindings with missing targets, and checks fail
  on them even if a keep record already exists. Checks suggest reviewing and
  keeping unassessed bindings whose targets may still be used.
- Pull and check suggest `--prefix` for operation and schema key collisions.
  An occupied binding key also explains how to rename the existing binding,
  including when that omission prevents pruning.
- Pull and check count repeated omissions with no item name in one warning
  when their status, rule and message match. The JSON pull report lists each
  omission.
- `ob show` and `ob validate` suggest `ob source add --from` for recognised
  YAML descriptions.
- A refresh no longer says it is unknown whether context is newly required
  for a binding preflight expects to need nothing, such as one it adds from a
  source without security.

- An invocation that returns a value outside an enum shows the masked,
  bounded value and caps a long list of choices.

- Invoke reads a replaced file and its kept context together if a source
  replacement wins the race with context lookup.

- On Unix, SIGTERM ends an invocation with a final cancellation frame and
  exit 143. SIGINT and SIGTERM say whether the call may have taken effect.

- A call looks for context stored for another document only where the system's
  store answers without a question. With the Secret Service on Linux it cannot,
  so there ob neither mentions such context nor offers to move it. On macOS that
  is so while the Keychain does not know the ob that asks. ob context list shows
  what is stored.

- An answer that ob cannot store no longer ends a call that still gives values.
  ob says so, and fails with the same message once the call is complete. Where
  ob cannot check the store first, the answer serves the call alone. Where ob
  tried to store it and then a deadline or a signal ends the call, ob still says
  that it is not stored.

- ob says before it asks whether to store a login that its renewal token does
  not fit beside it. It left the token out in silence.

- On Windows, stored context is a file that Windows encrypts for the user's
  account (DPAPI), and no longer a record in Credential Manager, which is too
  small for some logins. A login of any usual size fits, and a file is replaced
  as a whole. The entries of ob 0.1.0 there are not touched. ob does not read
  what an earlier build of this draft stored there, and says that it does not
  know its store. Delete `%APPDATA%\ob\contexts` and the entries of Credential
  Manager that begin with `org.openbindings.ob.context/`, then store the context
  again. In a session that gave Windows no password, such as SSH with a key, the
  keys may be missing. ob then says so and stores nothing.

- On Linux, a record in a Secret Service collection that stays locked is no
  longer taken for a missing one, and is not reported as removed.

- Context store readers and writers report a contended lock after 250 ms, and
  a system store that takes as long, since it may be asking a person.
  Invoke bounds the wait for the lock and for reading by its call deadline
  (`ERR_CONTEXT_LOCKED`). What it began to store or remove there it finishes.

- A security re-election names schemes declared by an embedded YAML
  description as it does for JSON.

- A passing OpenAPI pull check gives the file-based refresh command for an
  embedded description without an HTTP location. An explicit non-HTTP
  location stays the base of the replacement.

- OpenAPI pulls follow renamed path parameters and keep the caller's input
  names. When an operation moves to a new path or method, pull offers to
  update the binding whose key its operationId generates. If both the name
  and target changed, pull suggests an alias for each matching addition.
  When a binding's target is absent, invoke and validate --kinds give the
  source pull command that shows its proposals and unmatched bindings.
- OpenAPI pulls preserve literal pattern escapes and nullable form fields.
  A 3.0 or 3.1 binding can select its success media with `responseMedia`. Multipart
  parts declared `binary` send decoded bytes, and a concrete vendor JSON
  request media can match a structured-suffix key. The native client sends
  `Content-Length: 0` for a supplied empty body.
- OpenAPI preflight reports the cause of a refusal. Failed redirects name
  a query credential's origin restriction or the redirect limit. Basic
  prompts echo the user name and hide the password. Browser sign-in can use
  a loopback HTTP authorization URL from the description. Split-description
  summaries count missing files named in losses and omissions.
- Invocation errors give the adapter's reason after an HTTP status. For a missing
  operation they suggest close names, including names with a stored prefix.
  When none is close and the document has sources, they suggest checking
  what the sources leave out.
  An unbound operation gives the same binding hints as `ob compat`.
- A missing security or server choice points to `ob context set --operation`.
  Two empty menu answers end the call. Secret prompts discard type-ahead.
  OAuth token prompts name the token endpoint when supplied and explain why
  browser sign-in is unavailable. ob accepts HTTPS and loopback HTTP flow URLs.
  Values sent in a header, cookie or query parameter are masked in excerpts
  at any length, as credentials are.
- Context listings mark choices for operations that have left the document.
  They show values only for choices the matching source entry's kind declares.
  Other values stay masked, including every value in a stale or unchecked
  record. The OpenAPI kinds show scheme names, server and server variables.
  Server URLs omit userinfo, query and fragment.
  An unattended call names a matching record left behind when a document moved.
- `ob context set` names dropped nested members by path. `--dry-run` previews
  the replacement, including when `--operation` selects an operation's choices.
- A sent request's failure line includes the method and path with its query.
  It masks values under the same rules as response excerpts. A successful
  cross-origin redirect names both origins on standard error.
- Pull text shows the first ten added operations and groups notes about
  operation IDs. A split description gets one bundle warning for the files
  named by the loader and in the pull's inventory, loss and omission details.
  Conflicting sources get a prefix hint.
  The hint to keep a binding names the hand edit it is meant for.
- Source ingestion names duplicate keys and both locations.

- `ob validate --kinds` names the missing method when a binding's path exists
  in an embedded OpenAPI YAML description.
- The built-in OpenAPI kinds can again send bearer tokens over plain HTTP
  to localhost, 127.0.0.0/8 and ::1. Requests to these hosts always go
  directly, including document reads and redirect hops.
- A malformed security scheme in an OpenAPI description, or a reference to one
  that cannot be resolved, disables only the sign-ins that name it. An operation
  with another sign-in can be bound and called. In OpenAPI 3.2 a reference that
  lacks a base address or has more than one target still stops the whole call.
  When a source entry changes, no stored credential goes on to a login that is
  malformed or that `ob` does not know.
- An OpenAPI 3.2 description can name a login by a URI. The question for its
  credential, what `ob` says after a 401, hints about it, and what
  `ob source add --replace` and `ob context set` say of
  a stored one show neither the URI's userinfo nor the values of its query.
  The lists of the logins that a call can use, of stored names that the
  operation does not declare, and `ob context list` leave out the same. Where
  two logins in one question or list would look the same, each gets a number,
  such as `(1 of 2)`, which it has in the list, the menu and the questions of a
  call alike. An answer is stored under the exact name. In JSON `remedy.target`,
  the challenge, `schemes`, `credentialOrigins` and `credentialSchemes.declared`
  keep the exact name when only its display changes. If masking would
  otherwise reveal a protected value, the context pointer stops at a
  containing object and `diagnostic.remedyTargetShortened` is true.
  Do not replace that object to repair a member.
  `credentialSchemes.undeclared` is text for a person that can be masked. A
  chosen login named by a URI is no longer called one that the description does
  not declare.
- The Secret Service on Linux holds at most 8,192 bytes for one source of a
  document, and `ob` refuses to store more.
  Before, `secret-tool` cut a longer record and `ob` said that it was stored.
- `ob context list` reads the description of a source once, also where a choice
  is stored for each of many operations.
- `ob bundle` names the address that a redirect led to without its userinfo and
  query, since it can be a signed one.
- A form field that one body declares twice, by `properties` in two `allOf`
  entries, is read from both declarations. In rare cases its media type is
  another one now, or a request that was sent is refused.
- Two OpenAPI 3.2 documents that give the same `$self` no longer make the whole
  source unusable. Only an operation that refers to that address from another
  document is left out. A `$self` can hold userinfo.
- A form field whose schema has a `type` beside `anyOf` or `oneOf` is sent when
  one combination of them leaves it a type, as with a string beside string or
  null. It was refused.
- The braces of a Swagger 2.0 `basePath` are sent as text. The description was
  refused.

### Removed

- The unreleased registration preview, its runtime management interface,
  stored copies, and commands to expose, update and restore them. Give
  `ob` the file path or address. Use `ob shortcut add` to give it a short
  name. Removing a shortcut leaves the file and its sign-in in place.
  This change leaves delegate registrations alone.

- `ob source pull --keep`, which earlier builds of this working draft used to
  record kept bindings and schemas. It is now a usage error, and no keep
  record makes `--check` pass. Accept a proposal with `--apply=<entry>`.
- Go runtime, modules, generated runtime descriptors, embedded browser bundles,
  legacy qualification tooling, and Go-only CI from the active branch.
- The GoReleaser configuration and automatic Go release workflow. Publication
  is disabled while the Rust implementation is a command-surface preview.
- The built-in preview kind `example.openapi@1`, which earlier builds of this
  working draft carried; the OpenAPI kinds above take its place. Its name
  stays an illustration, as in the published interfaces' examples. A source
  of that kind is one this ob does not support; `ob source add <obi> <key>
  --from <description> --replace` adds its description again under the
  kind its edition selects.
- The earlier OpenAPI 3.2 previews `local.openapi-3.2.r3` and
  `local.openapi-3.2.r4`. `local.openapi-3.2.r5` replaces them
  both, with no alias, legacy runtime or way back. A source of a retired
  kind is one this ob does not support, and a refresh never switches it on
  its own. Review its bindings, then run `ob source add <obi> <key> --from
  <description> --kind local.openapi-3.2.r5 --replace` and store its context
  again. See [docs/openapi-3.2-r4.md](docs/openapi-3.2-r4.md).

## 0.1.0 — 2026-04-15

### Added

- `ob serve` — local HTTP server exposing ob's full capability surface with
  OAuth2 Authorization Code + PKCE authentication
- `ob mcp` — serve interface URLs as MCP tools for AI agents (Cursor, Claude
  Desktop, etc.) via stdio or HTTP transport
- Delegate system — pluggable binding executors (`exec:ob`, HTTP delegates)
  configured in `config.json`
- Context management — global credential and header storage for API
  authentication, accessible via CLI and `ob serve`
- SSRF protection on `/resolve` endpoint
- OpenBindings Interface discovery at `/.well-known/openbindings`
- `ob validate`, `ob diff`, `ob compat` — interface authoring and comparison
  tools
- `ob sync` — synchronize OBI documents with binding sources

### Changed

- Delegates and contexts are now stored in the environment-level `config.json`,
  replacing the previous workspace model
- `ob mcp` now takes interface URLs as positional arguments instead of reading
  from a workspace file
- OAuth tokens are validated through a single store with TTL eviction (fixes
  memory leak in earlier builds)

### Removed

- **Workspaces** — the workspace concept (`ob workspace`, `ob target`,
  `ob input`) has been removed entirely. Delegates and contexts are managed
  directly in the environment configuration.
- TUI browser — replaced by [Panjir](https://panjir.com), a dedicated web UI
  that connects to `ob serve` as an OpenBindings host
