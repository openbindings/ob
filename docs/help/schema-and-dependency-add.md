# Adding schemas and dependencies

## ob schema add

```text
Add a named schema

Usage: ob schema add [options] <obi> <name> [<schema>]

Add a JSON Schema 2020-12, an object or a boolean, under <name> in
schemas, where operations and other schemas reference it as
{"$ref": "#/schemas/<name>"}. The summary names the reference.

<schema> is JSON, @FILE, -, or a reference such as '#/schemas/Task',
which writes {"$ref": "#/schemas/Task"}; quote a leading # for the
shell. ob checks the schema, and the references in it, as ob validate
checks the document. <name> follows the name grammar (OBI-04).

At a terminal, ob asks for <schema> when it is not given. --yes, or a
document read from -, turns prompts off, and only one argument may read
standard input. An identical schema already under <name> is no change; a
different one is refused. To change a schema, edit the document in your
editor, then run ob validate; scripts use ob patch (see 'ob help obi').
After adding a schema nothing else references yet, a hint gives an
ob operation add command that uses it.

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing it.
With -F json, the report adds the arrays added (the new name) and
locations (where the new schema is).

Arguments:
  <obi>       The document to change: a path, or - for standard input
  <name>      The new schema's name
  <schema>    The schema: JSON, @FILE, -, or a reference such as
              '#/schemas/Task' (required without a terminal)

Options:
      --yes                Never prompt; a value not given is an error
      --dry-run            Write nothing; print the change
  -F, --format <format>    Output format: text (with --dry-run, a unified
                           diff) or json (a report holding the RFC 6902
                           patch that would apply, or that was applied)
                           [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  # A schema given inline
  ob schema add tasks.obi.json TaskId '{"type":"string"}'

  # From a file, previewed
  ob schema add tasks.obi.json Assignee @assignee-schema.json --dry-run

  # A second name for a schema the document has
  ob schema add tasks.obi.json Result '#/schemas/Task'

  # From standard input, reported as JSON
  printf '%s\n' 'false' | ob schema add tasks.obi.json Never - -F json

Exit status:
  0    added, or an identical schema was already under <name>
  2    bad arguments, such as no <schema> without a terminal; a value
       that is not JSON or a file that does not exist; <obi> is a URL or
       cannot be read
  3    refused: <name> already names a different schema, schemas is not
       an object, the result would break a rule, the file changed since
       ob read it, or the document declares no OpenBindings version, or
       one outside the 0.2 line; nothing was written
  See 'ob help exit-codes'.
```

## ob dependency add

```text
Add a dependency on an operation

Usage: ob dependency add [options] <obi> <key>

Add a dependency under <key> in dependencies: a point where the software
the document describes calls an operation. --operation names that
operation, which must be one of this document's own, by its key or an
alias; ob writes the key. Declare it first with ob operation add.

The operation supplies the input and output schemas of what the software
sends and takes there; the dependency names no realization to serve it. Each --kind names one kind acceptable at the
consumption point: a realization meets the dependency when its source's
kind is one of them. With no --kind the field is left out, and every
kind is acceptable. A dependency can come before the document has any
sources or bindings. ob compat <candidate> <obi> --dependency <key>
checks a candidate for it.

At a terminal, ob asks for --operation when it is not given. --yes, or a
document read from -, turns prompts off. An identical dependency already
under <key> is no change; a different one is refused. To change, rename
or remove a dependency, edit the document in your editor, then run
ob validate; scripts use ob patch (see 'ob help obi'). After adding one,
a hint gives the ob compat command that checks a candidate for it.

Like every edit, it changes <obi> in place, or filters - to standard
output, keeps the bytes it does not change, refuses a result that breaks
a rule the document met, and warns about an example it makes fail (see
'ob help documents'). --dry-run prints the change instead of writing it.
With -F json, the report adds the arrays added (the new key) and
locations (where the new dependency is).

Arguments:
  <obi>    The document to change: a path, or - for standard input
  <key>    The new dependency's key

Options:
      --operation <name>      The operation consumed, by key or alias
                              (required without a terminal)
      --kind <kind>           A kind acceptable at this consumption point
                              (repeatable; none means any kind)
      --description <text>    The dependency's description
      --yes                   Never prompt; a value not given is an error
      --dry-run               Write nothing; print the change
  -F, --format <format>       Output format: text (with --dry-run, a
                              unified diff) or json (a report holding the
                              RFC 6902 patch that would apply, or that was
                              applied) [default: text]
  -h, --help                  Print help (see a summary with '-h')

Examples:
  # Declare the operation the service calls, then where it calls it
  ob operation add tasks.obi.json notifyAssignee
  ob dependency add tasks.obi.json assigneeNotifier \
      --operation notifyAssignee

  # Acceptable only through an OpenAPI source, previewed as JSON
  ob dependency add tasks.obi.json assigneeNotifier \
      --operation notifyAssignee --kind example.openapi@1 \
      --description "Tells an assignee about a new task." --dry-run -F json

Exit status:
  0    added, or an identical dependency was already under <key>
  2    bad arguments, such as no --operation without a terminal;
       --operation identifies no operation of this document (the hint
       gives the ob operation add command that declares it); <obi> is a
       URL or cannot be read
  3    refused: --operation identifies two operations (OBI-05), <key>
       already names a different dependency, dependencies is not an
       object, the result would break a rule, the file changed since ob
       read it, or the document declares no OpenBindings version, or one
       outside the 0.2 line; nothing was written
  See 'ob help exit-codes'.
```
