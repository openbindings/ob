# Operations made of other operations

An operation of an OpenBindings interface document (OBI) can be a graph of
other operations of that document. `ob` then calls them and hands on their
values. Whoever calls the operation sees no difference.

The kind is `local.operation-graph.r1` and is a preview. Like any binding, a
graph can be replaced by another binding of the same operation.

## Try it

The practice files include two OBIs whose main operation is a graph. They use
`sort` and `du`, which macOS and Linux have. [Install](getting-started.md#install)
puts `ob` on your `PATH`.

Put the path of the practice files in the first line. They are in `docs/examples`
of the checkout, or in `examples/cli` of a folder with a built `ob`.

```sh
export EXAMPLES=/path/to/ob/docs/examples
mkdir -p "$HOME/ob-graphs"
cp "$EXAMPLES/outline.obi.json" "$EXAMPLES/folder.obi.json" "$HOME/ob-graphs/"
cd "$HOME/ob-graphs"
```

`outline.obi.json` is a macro for one person. Its operation `outline` asks `ob`
itself for the operations of an OBI, and then `sort` puts them in order:

```json
"outline.graph": {
  "operation": "outline",
  "source": "graphs",
  "data": {
    "nodes": { "read": "operationsOf", "sort": "inOrder" },
    "edges": [["$input", "read"], ["read", "sort"], ["sort", "$output"]]
  }
}
```

```console
$ ob invoke outline.obi.json outline --input '{"file":"folder.obi.json"}'
using binding outline.graph
["largest","rank","sizes"]
```

Registered, it is a command like any other:

```console
$ ob runtime register macros outline.obi.json --at my
interface:macros
registered macros from /home/sam/ob-graphs/outline.obi.json; it calls itself "My macros"; its commands are below ob my
$ ob my outline --file folder.obi.json
using binding outline.graph
["largest","rank","sizes"]
```

`ob runtime remove macros` takes the command away again.

`folder.obi.json` gives the ten largest files and folders in a folder, itself
included. `--preflight` shows what a call would run, and runs nothing:

```console
$ ob invoke folder.obi.json largest --input '{"folder":"."}' --preflight
{"binding":"largest.graph","source":"graphs","challenge":null,"programs":[{"environment":null,"file":"/usr/bin/sort","folder":"/home/sam/ob-graphs","operation":"rank","stdin":{"expression":"{'flags': {'r': true, 'n': true}, 'stdin': $}"},"words":[{"expression":"{'flags': {'r': true, 'n': true}, 'stdin': $}"}]},{"environment":null,"file":"/usr/bin/du","folder":"/home/sam/ob-graphs","operation":"sizes","stdin":null,"words":["-a","-k",{"member":"folder"}]}]}
```

A word in quotes is the same in every call. One like `{"member":"folder"}` or
`{"expression":"..."}` depends on what the step gets, so nobody can know it yet.
`"environment":null` means all of `ob`'s environment variables.

Without it, the call gives what you have there:

```sh
ob invoke folder.obi.json largest --input '{"folder":"."}'
```

## Write a graph

The source has the kind and no `data`. The binding's `data` has these members:

| Member | What it holds |
| --- | --- |
| `nodes` | The steps. Each name leads to the key of an operation of the document |
| `edges` | Where values go, as pairs of names. `$input` is what the caller gives, and `$output` is what the caller gets |
| `each` | Optional. `true` runs the graph [once for each value](#several-values) |

A step gets exactly the value that the step before it gave. If the two do not
fit, put the change in a binding's `input` or `output`, not in the graph. For a command
or an HTTP call that needs nothing of the value, set `input` to the text `"{}"`. A map
that names no member takes only objects, in any number, also one that repeats a member
name, which a direct HTTP call refuses. `ob source pull` writes such a map for every
OpenAPI operation without an input. If you change it to `"{}"`, `ob source pull --check`
no longer judges that binding and exits with 4. A graph
holds no conditions and cannot name a binding: each step uses the one binding of
its operation that `ob` can call. If it passes over another one, it says so before the
first step, and in `--preflight`.

Every step must be reachable from `$input`. Nothing has to come after a step, and
no edge has to lead to `$output`. A step whose answer nobody uses is called all the
same, the graph waits for it, and its failure is a failure of the graph.

`ob validate FILE --kinds` checks the names and that no edge leads back to an
earlier step. `ob invoke FILE OPERATION --preflight` looks through the whole
graph, starts nothing and lists the programs that it would start, with what the
document says of their words, folder, environment and input. `"programs":[]` means
that no step starts one. While a step needs a context, `programs` is left out.

### Conditions and approvals

An operation that gives nothing ends its branch: what comes after it is not
called. `null` and `[]` are values and do not end it. That is how a graph decides.
A binding can do it with an `output` expression:

```json
"output": "digest != current ? $"
```

`ob` can warn when a step's answer had content but the step gave no value.
A filter can leave everything out by design. A wrong name can do the same,
and a stream can carry just keepalives. The warning changes nothing about
which steps run.

Guard a step that changes something with an operation that gives a value only for
a clear yes.

### Several values

A step whose binding takes one value cannot follow one that can give several, such
as a program that is read by line or an OpenAPI 3.2 operation that declares only a
stream. `ob` refuses such a graph before its first
step. To call a step for each value, write an operation of its own with
`"each": true`, and call that:

```json
"payEach.graph": {
  "operation": "payEach",
  "source": "graphs",
  "data": {
    "nodes": { "pay": "pay" },
    "edges": [["$input", "pay"], ["pay", "$output"]],
    "each": true
  }
}
```

Its runs go one after another, and begin while the values still come. After a run
that fails, no other begins. Without any input value there is no run, and the call
ends well without a word about it.

Both `each` and the rule that a step is otherwise called at most once can still
change before the kind is published.

No kind that comes with `ob` takes several values in one call yet. So two
branches cannot come together in one step that needs both of their values.

### When a kind does not say how many

For some bindings `ob` cannot tell before the call how many values they take or
give. An OpenAPI 3.2 operation can declare JSON and a stream for the same answer, and
a tool that you installed for another kind has no way to say it. JSON errors under
`default` count here too, because `default` also covers every success code that the
description does not list. Set `responseMedia` in the binding's data to say which type
the call reads. `ob` does not refuse such a graph. It holds the values back:

- A step begins only once every step before it has ended well, and then gets all the
  values that came. What you give the graph yourself reaches a first step at once.
- What a step gives reaches the next steps only once its call has ended well. You get
  it at once if nothing comes after that step but the output.

So a live stream stands still at such a step until a limit ends the graph. `ob` names
these steps before the first call, and in `--preflight`. `ob validate --kinds` names
them too.

## What you can rely on

- **A step begins only when everything before it has ended well.** A program can
  write its answer and then fail, and no step begins on such a word. Only `each`
  begins earlier.
- **Nothing is repeated** after a failure, a lost answer or a deadline. Only a
  request that a service rejected for its sign-in can be sent again, with a
  renewed one. That happens at most once in a call, and not after the graph has
  stopped. It still counts as one call, and `ob` says it with the step.
- **Everything is looked at first.** A missing sign-in, a missing program or a
  graph that leads back to itself ends the call before its first step. A missing
  sign-in is named last, once nothing else is in the way.
- **Several values for a step that takes one can show only during the run,** for
  example where two edges lead to it. A branch may give no value, so `ob` cannot
  refuse such a graph beforehand. If both bring one, everything before that step
  has acted, and only then the graph fails. `ob validate --kinds` warns where two
  edges lead to such a step, but does not find every case.
- **One version for the whole run.** An update of a registered interface reaches
  the next call. After a removal, no further step begins.
- **Each step uses its own sign-in,** the one that is stored for its source with
  `ob context set`. `--context` is refused for a graph. If an OBI at a URL has
  changed what this graph or one of its steps does since you gave a sign-in, `ob`
  asks before the first step. That includes steps that send no sign-in, because one
  step can decide what the next one sends (`ob help sign-ins`).
- **Nothing private from an address.** From an address `ob` starts no program and
  calls nothing on this computer or in a private network. If a step would, by a
  program or by the address in its URL, `ob` refuses the graph before the first
  step. A name that leads to such an address shows only when `ob` connects: then
  that step ends the graph, and earlier steps may have acted (`ob help programs`).
- **`ob` asks once.** For an OBI registered from a URL, it shows every program before the
  first step, with the words, folder, environment and input that the document
  fixes, and says what depends on earlier steps. The yes holds for these files and
  this call. A step that would start any other file is refused.

## When something fails

The first failure ends the graph. Steps that are at work may take up to 30 more
seconds to end, because a payment that is on its way is better finished than cut
off. Input that breaks off, for example with a line that is no JSON, ends the graph
in the same way. If the graph that you called has [`each`](#several-values), its run
at work then goes on to its end, however long it takes, and no other one begins. A
graph with `each` inside another one has the 30 seconds.

Ctrl-C and `--timeout` stop everything at once. A graph ends with `ERR_CANCELLED`
then, also if it had only waited so far. If a step had waited for a sign-in, the end
says so, and whether that step had sent anything.

`ob` names the step, says why, and lists what became of each step that began:

| It says | What that means |
| --- | --- |
| completed | The step ended well |
| had no effect | It was refused, or is known not to have done anything |
| may have acted | It failed or was stopped, and nobody knows how far it got |

With `each`, a step can end differently from one run to the next. Then `ob` counts:
`step "pay" completed 2 times and may have acted once`.

The exit status is 3 only if nothing was done. As soon as one step completed or
may have acted, it is 1, and after Ctrl-C 130. `-F json` has the same as
`graph`, for programs:

```json
{"cause":"call","node":"pay","outcome":"failed","calls":{"reserve":{"completed":1},"pay":{"mayHaveActed":1}}}
```

This form is `ob`'s own. The kind says what a report must tell, and not how. The
members, of which `cause` is always there:

| Member | What it holds |
| --- | --- |
| `cause` | Why the graph ended. `graph`: the document or the graph is not valid. `supplier`: a step has no binding that `ob` can use. `loop`: a graph is inside itself. `several`: several values for a step that takes one. `call`: a step did not end well. `notTaken`: a step left a value unread. `input`: the input broke off. `cancelled`: somebody cancelled, or the graph around this one ended. `host`: `ob` did not let a step begin, for example because the registered interface was removed meanwhile, or one of its limits was reached |
| `node` | The step, if one is concerned |
| `outcome` | With `call`: `refused`, `contextRequired` or `failed` |
| `identifier` | The error code of the step, if it had one |
| `data`, `reason` | What the step said when it ended, unchanged. For a step that is a graph, `data` is its own report |
| `needs` | What the step needs before it can be called. `nodes` leads to the step, from the outside in, and `description` is what its call said |
| `askedAgain` | The steps that asked their service a second time, after it had rejected a sign-in. One in a graph inside this one is written like `order/pay`, unless that graph has its own report here |
| `calls` | For each step that was called, how often it `completed`, had `noEffect` or `mayHaveActed`. A step that is not named was not called |
| `finishedRuns` | With `each`: how many runs ended well |
| `within` | The graphs inside this one that were still at work, each with its `node` and `report` |
| `message` | A text for people. Its words can change |

A report that would be longer than 60 KiB is shortened, and the `message` then ends
with `(this report is shortened, as it would be too long)`. `ob` leaves out only as
much as it must, in this order, also in the reports inside it:

1. `needs`, `reason`, `data` of a step that is no graph, and the end of a message of
   more than 1,000 characters
2. `within`
3. `data` of a step that is a graph
4. `calls` and `askedAgain`
5. `node`, `outcome` and `identifier`

So if a shortened report has no `calls`, that does not say that nothing was called.
The exit status and the code of the error are never left out. The description of a
sign-in or a program that is missing is shortened above 60 KiB too, and says so.

If something of a step may still run, because `ob` could not stop it, that is said
too, with the name of the step.

A new call starts from the beginning and makes every step again, also those that
had completed. Look at the list before you repeat it.

### If `ob` itself is killed

After `kill -9`, a crash or a loss of power, `ob` cannot say what became of the
steps, and it keeps no record of them. No further step of this graph begins. What was
done stays done: `ob` neither undoes nor repeats anything, also not at its next start.

On macOS and Linux, a program that was at work is not stopped. It can still end early
when it next writes, and its input ends, which it may take as complete. If it is
another `ob` that runs a graph, that graph goes on. On Windows the program ends with
`ob`. A request may have arrived, though nobody got the answer.

So count every step as one that may have acted. To see what ran, look where the
steps leave something: at the service, in the files, or in a program's own log. `ps`
shows a program that is still at work. Then decide whether to call again.

## Limits

A graph can have 1,000 steps, with those of the graphs inside it, and 8 graphs
inside one another. At most 16 steps are at work at a time, those of the graphs
inside it included. If a step starts an `ob` of its own and that one runs a graph,
that graph has half as many, but never fewer than 2. These numbers are fixed. A
graph that needs more at once is refused before its first step.

`ob` cannot choose yet who carries out a dependency, so a step that names one is
refused.

`ob` looks at a graph for at most 2 minutes. If it has not been through all of it by
then, the call is refused, and no step has begun. If your own `--timeout` passes
during the look, the call was not sent either, and the exit status is 2.

The values that wait at the same time, in front of steps and for whoever reads the
output, can have 256 MiB in all. They are counted as JSON, and a value that waits in
front of two steps counts twice. If there would be more, the graph ends as after a
failure, and the report names the step. It names none if the values wait for the
reader of the output.

A graph may run for 24 hours. Then `ob` ends it, also if it only hands on a feed
that never ends, such as a live log. `--timeout` sets another limit for the whole
call, a shorter or a longer one. It also replaces the 2 minutes. For example, for
a graph of your own:

```sh
ob invoke logs.obi.json watch --timeout 72h
```

An operation that is no graph has no such limit.

These are decisions of `ob`, and not of the kind. Another program that runs the same
graph can decide otherwise:

- An update of a registered interface lets a run go on with the version it began
  with. A removal lets no further step begin.
- A limit ends the whole run, and not only what waits in it.
- A step whose service rejected its sign-in is asked once more if `ob` has another.
- `--context` is refused for a graph. Each step uses what is stored for its source.
- A node cannot say which binding it uses. If `ob` can call several bindings of an
  operation, the graph is refused, also if the document prefers one of them.
- The look at a graph may take 2 minutes, the whole run 24 hours, and steps at work
  get 30 seconds to end after another one failed.
- At most 64 values or 1 MiB wait in front of a step, unless it must have them all
  before it begins. Then whoever gives them waits.
  A larger value waits there alone. All values that wait can have 256 MiB.
- A failed step that only read something counts as one that may have acted, unless
  it is known not to have been carried out.
- There is no limit yet for how many graphs a step's program starts in all.
  `--timeout` covers the time.
