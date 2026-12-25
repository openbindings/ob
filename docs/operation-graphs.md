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

Put the path of the practice files in the first line. They are in `examples/cli`
of a release candidate folder, or in `docs/examples` of a checkout.

```sh
export EXAMPLES=/path/to/release-candidate/examples/cli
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
app:macros
registered macros from /home/sam/ob-graphs/outline.obi.json; it calls itself "My macros"; its commands are below ob my
$ ob my outline --file folder.obi.json
using binding outline.graph
["largest","rank","sizes"]
```

`folder.obi.json` gives the ten largest files and folders in a folder. `--preflight`
shows what a call would run, and runs nothing:

```console
$ ob invoke folder.obi.json largest --input '{"folder":"."}' --preflight
{"binding":"largest.graph","source":"graphs","challenge":null,"programs":["/usr/bin/du for \"sizes\"","/usr/bin/sort for \"rank\""]}
```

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
fit, put the change in a binding's `input` or `output`, not in the graph. A graph
holds no conditions and cannot name a binding: each step uses the one binding of
its operation that `ob` can call.

`ob validate FILE --kinds` checks the names and that no edge leads back to an
earlier step. `ob invoke FILE OPERATION --preflight` looks through the whole
graph, starts nothing and lists the programs that it would start.

### Conditions and approvals

An operation that gives nothing ends its branch: what comes after it is not
called. That is how a graph decides. A binding can do it with an `output`
expression:

```json
"output": "digest != current ? $"
```

Guard a step that changes something with an operation that gives a value only for
a clear yes.

### Several values

A step whose binding takes one value cannot follow one that can give several, such
as a program that is read by line. `ob` refuses such a graph before its first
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
that fails, no other begins.

No kind that comes with `ob` takes several values in one call yet. So two
branches cannot come together in one step that needs both of their values.

## What you can rely on

- **A step begins only when everything before it has ended well.** A program can
  write its answer and then fail, and no step begins on such a word. Only `each`
  begins earlier.
- **Nothing is started twice.** Not after a failure, a lost answer or a deadline.
- **Everything is looked at first.** A missing sign-in, a missing program or a
  graph that leads back to itself ends the call before its first step. A missing
  sign-in is named last, once nothing else is in the way.
- **One version for the whole run.** An update of a registered interface reaches
  the next call. After a removal, no further step begins.
- **Each step uses its own sign-in,** the one that is stored for its source with
  `ob context set`. `--context` is refused for a graph.
- **`ob` asks once.** For an OBI from a URL, it names every program before the
  first step. The yes holds for these files and this call.

## When something fails

The first failure ends the graph. Steps that are at work may take up to 30 more
seconds to end, because a payment that is on its way is better finished than cut
off. Ctrl-C and `--timeout` stop everything at once.

`ob` names the step, says why, and lists what became of each step that began:

| It says | What that means |
| --- | --- |
| completed | The step ended well |
| had no effect | It was refused, or is known not to have done anything |
| may have acted | It failed or was stopped, and nobody knows how far it got |

The exit status is 3 only if nothing was done. As soon as one step completed or
may have acted, it is 1. `-F json` has the same as `graph`, for programs:

```json
{"cause":"call","node":"pay","outcome":"failed","calls":{"reserve":{"completed":1},"pay":{"mayHaveActed":1}}}
```

If something of a step may still run, because `ob` could not stop it, that is said
too, with the name of the step.

A new call starts from the beginning and makes every step again, also those that
had completed. Look at the list before you repeat it.

## Limits

A graph can have 1,000 steps, with those of the graphs inside it, and 8 graphs
inside one another. At most 16 steps are at work at a time, those of the graphs
inside it included. If a step starts an `ob` of its own and that one runs a graph,
that graph has half as many, but never fewer than 2. These numbers are fixed. A
graph that needs more at once is refused before its first step.

`ob` cannot choose yet who carries out a dependency, so a step that names one is
refused.

A graph may run for 24 hours. Then `ob` ends it, also if it only hands on a feed
that never ends, such as a live log. `--timeout` sets another limit for the whole
call, a shorter or a longer one:

```sh
ob invoke logs.obi.json watch --timeout 72h
```

An operation that is no graph has no such limit.
