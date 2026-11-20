# Adding schemas and dependencies

## ob schema add

```text
Add a named schema

Usage: ob schema add [options] <obi> <name> [<schema>]

Add a JSON Schema 2020-12 object or boolean to the document's schemas
map (§5.5). Refer to it from another schema with {"$ref":"#/schemas/Task"}
when its name is Task. The success message includes the reference.

Use a reference as the schema argument to write a $ref object. Quote a
leading # in the shell. ob checks the schema and its references in the
edited document under the same rules as ob validate. At a terminal, omit
<schema> to enter it at a prompt. Give the value explicitly when using
--yes or reading the document from standard input.

The edit preserves untouched bytes and replaces a file atomically. With
<obi> given as -, the edited document goes to standard output. Only one
input can be -. With -F json the report holds the RFC 6902 patch, added
(the new name), and locations (its position in the resulting document).
Both arrays are empty on an identical add. Use --dry-run with -F json
when <obi> is -. See 'ob help documents' for the edit guard.

Arguments:
  <obi>       The document to change, a path or - for standard input
  <name>      The new schema's name
  <schema>    Inline JSON, @FILE, - for standard input, or a named schema
              reference such as '#/schemas/Task'. Required in scripts.

Options:
      --yes                Run without prompting
      --dry-run            Preview the edit as a unified diff or JSON report
  -F, --format <format>    Output format, text or json [default: text]
  -h, --help               Print help (see a summary with '-h')

Examples:
  ob schema add tasks.obi.json TaskId '{"type":"string"}'
  ob schema add tasks.obi.json Assignee @assignee-schema.json --dry-run
  ob schema add tasks.obi.json Result '#/schemas/Task'
  printf '%s\n' 'false' | ob schema add tasks.obi.json Never - -F json

Exit status:
  0    added, or an identical schema was already under <name>
  2    invalid arguments, unreadable input, a URL for <obi>, a missing
       schema without a prompt, or a value that cannot be read as JSON
  3    refused because <name> holds a different schema, schemas is not
       an object, the result would break a rule, the file changed since
       it was read, or the document declares an unsupported version
  See 'ob help exit-codes'.
```

## ob dependency add

```text
Add a dependency on an operation

Usage: ob dependency add [options] <obi> <key>

Declare a consumption point under <key> in dependencies (§5.4). Name the
operation the software consumes with --operation. ob accepts its key or
an alias and writes the key. Repeat --kind to list acceptable kinds.

The operation in this document supplies the contract. Each --kind is one
exact, non-empty kind name. The kinds must be distinct. A realization
under any listed kind meets the constraint. With no --kind, the field is
absent and every kind is acceptable. Repeating an add with the same kinds
in a different order keeps their stored order. A dependency can be
declared before the document has any sources or bindings.

At a terminal, omit --operation to enter its key or alias at a prompt.
Give --operation explicitly when using --yes or reading the document
from standard input.

The edit preserves untouched bytes and replaces a file atomically. With
<obi> given as -, the edited document goes to standard output. With
-F json the report holds the RFC 6902 patch, added (the new key), and
locations (its position in the resulting document). Both arrays are empty
on an identical add. Use --dry-run with -F json when <obi> is -. See
'ob help documents' for the edit guard.

Arguments:
  <obi>    The document to change, a path or - for standard input
  <key>    The new consumption point's key

Options:
      --operation <name>     The local operation's key or alias.
                             Required in scripts.
      --kind <kind>          An acceptable kind (repeatable). Omit for any kind.
      --description <text>   The dependency's human-readable description
      --yes                  Run without prompting
      --dry-run              Preview the edit as a unified diff or JSON report
  -F, --format <format>      Output format, text or json [default: text]
  -h, --help                 Print help (see a summary with '-h')

Examples:
  ob dependency add tasks.obi.json queue --operation createTask
  ob dependency add tasks.obi.json inbox --operation acme.tasks.listTasks \
      --kind example.openapi@1 --kind example.mcp@1 --description "Inbox view"
  ob dependency add tasks.obi.json audit --operation completeTask --dry-run -F json

Exit status:
  0    added, or an identical dependency was already under <key>
  2    invalid arguments, unreadable input, a URL for <obi>, a missing
       operation without a prompt, or an operation name that identifies none
  3    refused because the operation name is ambiguous, <key> holds a
       different dependency, dependencies is not an object, the result
       would break a rule, the file changed since it was read, or the
       document declares an unsupported version
  See 'ob help exit-codes'.
```
