# Calling a command-line program with ob

An OpenBindings interface document (OBI) can describe a program on your
computer as well as a service. `ob` then runs the program for each call. Its
arguments, options and standard input come from the operation's input, and what
it writes becomes the output. This works on macOS, Linux and Windows, and the
kind it uses, `local.usage-7.7.r2`, is a preview.

Two texts are involved:

- A [Usage](https://usage.jdx.dev) file describes the program as it is: its
  commands, arguments, options and exit statuses. It knows nothing of OBIs.
- The OBI's binding says how one operation uses one of those commands.

## Try it

You need `ob`, which [Install](getting-started.md#install) puts on your `PATH`,
and Python 3. The practice files include a small notebook program, `notes`, its
Usage file and an OBI for it. `notes` is a script, and on Windows `ob` runs only
programs such as an `.exe` file, so `notes` needs macOS or Linux. What this page
says of writing the source and its bindings also applies on Windows, for a program
that `ob` can run there.

Put the path of the practice files in the first line. They are in
`docs/examples` of the checkout, or in `examples/cli` of a folder with a built
`ob`.

```sh
export EXAMPLES=/path/to/ob/docs/examples
mkdir -p "$HOME/ob-notes"
cp "$EXAMPLES/notes" "$EXAMPLES/notes.usage.kdl" "$EXAMPLES/notes.obi.json" "$HOME/ob-notes/"
cd "$HOME/ob-notes"
export PATH="$PWD:$PATH"
```

```console
$ ob invoke notes.obi.json addNote --input '{"title":"Fix the gate","tags":["home","garden"],"body":"The latch sticks."}'
using binding addNote.graph
"note 1"
$ ob invoke notes.obi.json findNotes --input '{"word":"gate"}'
using binding findNotes.cli
[{"title":"Fix the gate","tags":["home","garden"],"body":"The latch sticks."}]
```

Direct use of `writeNote` can add a note and expose raw stdout. Review
access separately. Never call it as a preview.

Inspect `ob invoke notes.obi.json addNote --input '{"title":"Oil the hinge","tags":["home"]}' --preflight`.
The graph calls `writeNote` and passes its stdout to `readNoteID`. Check the
program and folder before proceeding. The calculation sees the returned
text. If it fails, the note may already be in the notebook. Do not add it
again without checking.

## Write the source

The source holds the text of the Usage file. This is the one for `notes`:

```kdl
name "notes"
bin "notes"
cmd "add" help="Add a note" {
  arg "<title>"
  flag "--tag <tag>" var=#true help="A label. Repeat it for more"
}
cmd "find" help="Find notes by a word of the title" {
  arg "<word>"
  flag "--limit <count>" help="Stop after this many"
  flag "--format <format>"
  output "text" default=#true
  output "json" framing="json"
  select "--format"
  exit_code 1 "no title has the word"
  exit_code 3 "the notebook is damaged"
}
cmd "export" help="Print every note, one line of JSON for each" {
  output "lines" framing="jsonl" default=#true
  exit_code 3 "the notebook is damaged"
}
```

`bin` is the program that `ob` looks for in the folders of `PATH`. `var=#true`
lets an option be given more than once. `output` names a form the program can
write, and `select` names the option that chooses it.
`docs/examples/ob.usage.kdl` in a checkout is a larger file, made from the
commands of `ob` itself.

Put the file in an OBI with `ob source add`:

```sh
ob init mine.obi.json --name Notes
ob source add mine.obi.json cli --from notes.usage.kdl
```

This command adds only the Usage source. The complete example also
declares sources for the graph and the standalone calculation.

The source holds the text of the file. When the file changes, give the second
command again with `--replace`. If `ob` does not take a file,
`--kind local.usage-7.7.r2` makes it say why.

There is no pull for this kind. You write the operations and their bindings in
the file, and choose names that would still make sense without this program.

## Write a binding

An operation from `notes.obi.json`, shortened, and its binding. Put the
operation into `operations` of `mine.obi.json`. The file has no `bindings` yet,
so add `"bindings": { ... }` beside `sources` and put the binding there.

```json
"writeNote": {
  "input": {
    "type": "object",
    "properties": {
      "title": { "type": "string" },
      "tags": { "type": "array", "items": { "type": "string" } },
      "body": { "type": "string" }
    },
    "required": ["title"],
    "additionalProperties": false
  },
  "output": { "type": "string" }
}
```

```json
"writeNote.cli": {
  "operation": "writeNote",
  "source": "cli",
  "data": {
    "command": "add",
    "input": {
      "args": { "title": "title" },
      "flags": { "tag": "tags" },
      "stdin": "body"
    }
  }
}
```

`command` is the command as you would type it after the program's name, such as
`add` or `remote add`. A command whose own name holds a space needs a list, such
as `["remote add"]`. Leave `command` out for a program without commands.

### From the input to the program

In `input`, the name on the left is the program's and the text on the right is a
member of the operation's input.

| Part | What it gives the program |
| --- | --- |
| `args` | Arguments, by their names in the Usage file |
| `flags` | Options, by their names in the Usage file without the hyphens. A list repeats an option that has `var=#true`. For a switch, the member is `true` or `false` |
| `stdin` | Standard input, as text. With `"stdinFraming": "json"`, the value is written as JSON. Neither gets a line end that the value does not have |

- `{"const": "20"}` in place of a member's name gives the same value in every
  call. An empty map or one with constants alone needs no input.
  Earlier previews could refuse a supplied non-object. Now even `false`,
  `null` and arrays can start the command. For example,
  `{"stdin":{"const":"now"}}` writes `now` once for a call with `false` followed by `null`.
  Two separate calls each write `now`.
  A map with any lookup requires an object when you supply a value.
  This includes optional arguments and an argument mapped from the
  literal member name `*`. Member names must be unique throughout.
- A member the caller leaves out gives no word. If a required argument or option
  is missing from the assembled command, `ob` refuses the call before launch.
- A map normally ignores members it does not name. Set `"closed":true` on a
  map of named reads to require an object and refuse unknown names. A direct
  call with an open map can warn about ignored members.
  `ob validate notes.obi.json --kinds` lists those that the operation declares,
  and `ob validate notes.obi.json --operation addNote --input '{"title":"Fix"}'`
  checks an input against the operation before a call.
- Supply text for a word. To convert a number to text, ask the caller for
  text or use a separate operation. To pass one JSON value unchanged, use
  `"input":{"stdin":{"whole":true}}` and `"stdinFraming":"json"`. Add
  `"required":true` beside `whole` if absence must prevent launch. JSON
  null still supplies a value.
- `ob` writes values that start with a hyphen so that the program does not take
  them for options. No shell reads the words, so nothing needs quoting.
- On Windows, never give `cmd` a word from the input. It reads its words again by
  rules of its own, and `ob` cannot quote for them. A value such as
  `x" & del notes.txt & "` would run `del`.
- On every system, a shell runs a word that it takes as code, as in `sh -c` and
  `powershell -Command`. Never give it one from the input there.

### From the program to the output

Standard output becomes one value, or [one for each
line](#one-output-for-each-line) of JSON Lines.

| You want | In the binding |
| --- | --- |
| The text as it is | Nothing |
| JSON, where the Usage file declares an output for it | `"format": "json"`, with that output's name. `ob` adds the option that selects it |
| JSON, where the file declares no outputs | `"stdoutFraming": "json"` |
| An output for each line of JSON Lines | Nothing, where the Usage file declares the output with `framing="jsonl"`. Where it declares no outputs, `"stdoutFraming": "jsonl"` |
| The ID in a decoded JSON object | `"output":{"pointer":"/id"}` |
| The exit status and complete stdout | `"output":{"receipt":true}` with text or JSON framing |

### One output for each line

Some programs print JSON Lines: one JSON value on each line. The Usage file
says so with `framing="jsonl"`, as for `export` above. The binding needs no more
than the command:

```json
"listNotes.cli": {
  "operation": "listNotes",
  "source": "cli",
  "data": { "command": "export" }
}
```

```console
$ ob invoke notes.obi.json addNote --input '{"title":"Oil the hinge","tags":["home"]}'
using binding addNote.graph
"note 2"
$ ob invoke notes.obi.json listNotes
using binding listNotes.cli
{"title":"Fix the gate","tags":["home","garden"],"body":"The latch sticks."}
{"title":"Oil the hinge","tags":["home"],"body":""}
```

Each line is an output of its own, and the caller has it while the program still
runs. So this also suits a program that goes on, such as one that follows a log.
Many programs hold back what they write to anything but a terminal: have yours
flush each line, as `notes` does.

To return the title of each note, add `"output":{"pointer":"/title"}` to
the binding data. A missing title fails the call. A title of JSON null is
a value. Earlier titles remain delivered.

To filter notes, use a separate operation. For example, a standalone
JSONata operation can evaluate `'garden' in tags ? $` on one note.
Connect `listNotes` to it with an Operation Graph and select
`independent` on the receiving node. Each delivered note starts its
own evaluation. A note without that label yields no output. The graph
can start downstream work before the program exits. Check that the
operation may receive the note and that acting on each result is safe.

If the program fails in the end, so does the call. The outputs it has given
stand.

### Exit statuses

0 is success. Any other status means that the call failed, and `ob` then shows
the status, what the Usage file says of it and the end of standard error.

Some programs use another status for an ordinary answer, such as 1 for "nothing
found". List those in `failure`. The call then succeeds, with what the program
wrote as its output:

```json
"findNotes.cli": {
  "operation": "findNotes",
  "source": "cli",
  "data": {
    "command": "find",
    "format": "json",
    "input": { "args": { "word": "word" }, "flags": { "limit": { "const": "20" } } },
    "failure": [1]
  }
}
```

```console
$ ob invoke notes.obi.json findNotes --input '{"word":"boat"}'
using binding findNotes.cli
[]
$ echo $?
0
```

Status 3 is not in the list, so a damaged notebook is still a failure. Here is
one in a folder of its own:

```console
$ mkdir -p damaged && echo broken > damaged/notes.json
$ (cd damaged && ob invoke ../notes.obi.json findNotes --input '{"word":"gate"}')
using binding findNotes.cli
error: findNotes.cli did not complete; the call may have taken effect: notes find ended with exit status 3: the notebook is damaged (openbindings.usage.status)
  notes said:
    notes.json is not a notebook
```

A listed status uses the same selection as zero. To distinguish them,
request a receipt holding `exit` and `stdout`. This shares those details
with the next operation. Use it only where that disclosure is intended.
JSON Lines can arrive before exit and cannot carry a final receipt.
A failed command can already have acted.

## Several values in one call

Suppose a command takes a variadic argument `file` and your binding maps
`{"args":{"file":"file"}}` from the input. Give the call
`{"file":["a","a"]}` and then `{"file":"b c"}`. The program starts once.
Its three argument words are `a`, `a` and `b c`. If the command permits
only two words, it never starts. The planner applies the command's limits,
flag conflicts and separators to the assembled arguments.

This can start a program where an older build refused a second input.
For one launch per occurrence, use an independent receiving node instead.
For text stdin, giving `"A"` and then `"B"` writes `AB` without a separator.
Two empty texts give an empty input. A constant stdin place supplies its
value once. If a later contribution is invalid, the program never starts.
Two JSON texts cannot both fill the single JSON stdin value.

## Check it

These commands check what you wrote:

```sh
ob validate mine.obi.json --kinds
ob invoke mine.obi.json writeNote --input '{"title":"Fix the gate"}' --preflight
```

The first finds a command, argument or option that the Usage file does not have.
If it says `0 bindings`, it has checked none: your binding is not in the file.
The second shows the exact words. `ob kind local.usage-7.7.r2` lists everything a
binding can hold, and `ob kind local.usage-7.7.r2 -F json` has it as a schema.

### What `ob` does not carry out

A counted flag such as `flag "-v --verbose" count=#true var=#true` accepts
a whole number from zero up. A count of two sends `--verbose --verbose`.

For `flag "--color [when]" default_missing="always"`, leave out the flag
or give it text. For example, `{"flags":{"color":"never"}}` sends
`--color=never`. Empty text sends `--color=`. You cannot yet ask for the
bare `--color` that supplies `always`.
A flag with an optional value and no long spelling remains unsupported.
An `include "other.kdl"` anywhere in the file prevents all calls through
that source.

Try each option you bind with `--preflight` before sharing a file.
See the [Usage rules for these cases](https://github.com/openbindings/spec/blob/8366b7b92b48275e22f4e52e18f131a78bd375b3/binding-specs/usage-7.7/openbindings.usage-7.7.md#121-what-is-left-out).

## What to know before you share one

- `ob` can run a program named in a local OBI without asking. It starts
  no program from an address. Save the OBI with `ob get` and check the
  file and the program it names before calling it.
- The program can do whatever you can do.
- An OBI does not bring the program with it. Whoever uses it needs a program of
  that name in their `PATH`, or gives its file as context:
  `ob context set notes.obi.json cli @context.json`, with
  `{"program": "/opt/notes/bin/notes"}` in the file.

`ob help programs` has the rest: folders, environment, time limits, calls inside
calls and what differs on Windows. You can also write
`ob notes.obi.json add-note` for `ob invoke notes.obi.json addNote`. See [Give a
document its own commands](getting-started.md#give-a-document-its-own-commands).
