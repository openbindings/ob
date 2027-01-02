# Operations made of other operations

An operation of an OpenBindings interface document (OBI) can be a graph of
other operations of that document. `ob` then calls them and hands on their
values. Callers can inspect each operation and its binding. Check the extra
permissions and data paths before substituting a graph. In the example,
a direct call to `readDocument` returns the full document. A call to
`sortSizes` returns every sorted line. Permission to see a list of names or
ten results does not imply permission to call those helpers directly.

The kind is `local.operation-graph.r1` and is a preview. Like any binding, a
graph can be replaced by another binding of the same operation.

## Try it

The practice files include two OBIs whose main operation is a graph. They use
`sort` and `du`, which macOS and Linux have. [Install](getting-started.md#install)
puts `ob` on your `PATH`.

Put the path of the practice files in the first line. They are in `docs/examples`
of the checkout, or in `examples/cli` of a folder with a built `ob`. The last line
keeps what `ob` stores in this folder, away from your own settings, until you close
the terminal.

```sh
export EXAMPLES=/path/to/ob/docs/examples
mkdir -p "$HOME/ob-graphs"
cp "$EXAMPLES/outline.obi.json" "$EXAMPLES/folder.obi.json" "$HOME/ob-graphs/"
cd "$HOME/ob-graphs"
export OB_CONFIG_DIR="$PWD/config"
```

`outline.obi.json` is a macro for one person. Its operation `outline` asks `ob`
itself for the operations of an OBI, and then `sort` puts them in order:

```json
"outline.graph": {
  "operation": "outline",
  "source": "graphs",
  "data": {
    "nodes": { "read": { "operation": "operationsOf" }, "sort": { "operation": "inOrder" } },
    "edges": [["$input", "read"], ["read", "sort"], ["sort", "$output"]]
  }
}
```

```console
$ ob invoke outline.obi.json outline --input '{"file":"folder.obi.json"}'
using binding outline.graph
["largest","rank","sizes","sortSizes","takeLargest"]
```

You can also name the file first and give the operation its input as an option.

```console
$ ob outline.obi.json outline --file folder.obi.json
using binding outline.graph
["largest","rank","sizes","sortSizes","takeLargest"]
```

`folder.obi.json` gives the ten largest files and folders in a folder, itself
included. Inspect the programs without running them.

Run `ob invoke folder.obi.json largest --input '{"folder":"."}' --preflight`.
Look for `du` in the `sizes` step and `sort` in `sortSizes`, inside `rank`.
The latter uses fixed options and takes the whole listing on standard input.
The calculation `takeLargest` reads the sorted text. Review those names and
the resolved programs before the call. A word such as `{"member":"folder"}`
depends on a value the step will receive.
A piece like `{"flag":"apply","member":"choice"}` names the flag that
`choice` controls. It can contribute no words, one word such as
`--apply=now`, or several words, depending on the flag and the value.
`"environment":null` means all of `ob`'s environment variables.

Without it, the call gives what you have there:

```sh
ob invoke folder.obi.json largest --input '{"folder":"."}'
```

## Write a graph

The source has the kind and no `data`. The binding's `data` has these members:

| Member | What it holds |
| --- | --- |
| `nodes` | The steps. Each name leads to an object whose `operation` is the key of an operation in this document. The optional `inputValueDistribution` sets [which values belong in a call](#where-branches-meet) |
| `edges` | Where values go, as pairs of names. `$input` is what the caller gives, and `$output` is what the caller gets |

A node always names an operation, including when an implementation is
injected. The graph does not choose the supplier. For a step written as
a bare string in an older preview file, put the operation key in an object,
as in `"read": { "operation": "operationsOf" }`.

An edge carries a value unchanged. Put any conversion in the binding.
In OpenAPI and Usage a map that looks up a member requires an object
when you supply a value. Optional lookups and OpenAPI rest slots count.
An empty map or one with constants alone can ignore any admitted value.
Member names must still be unique throughout the value.

**Migration from earlier previews.** A step with `input: {}` can now
start on `false`, `null` or an array. This includes maps written by
`ob source pull` for OpenAPI operations without input. An independent
step can act once for each occurrence. A later failure leaves earlier
effects in place.

If a rebuild requires an affirmative acknowledgment, put a separate
operation before it. For a boolean input, the standalone JSONata expression
`$ = true ? {} : $error("Acknowledgment required")` produces one object
only on true. An empty request map alone accepts both booleans. A successful
call without output supplies no acknowledgment. When `ob` passes over another binding for an operation, it
says so before the first step and in `--preflight`.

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
A separate operation can filter one input with the standalone expression
`digest != current ? $`. To test each item separately, choose independent
delivery on that receiving operation. Check for later failure even after
the first item passes.

`ob` can warn when a step's answer had content but the step gave no value.
A filter can leave everything out by design. A wrong name can do the same,
and a stream can carry just keepalives. The warning changes nothing about
which steps run.

Guard a step that changes something with an operation that gives a value only for
a clear yes.

### Where branches meet

By default, all values from one call go into one call of the receiving step.
Values from different calls go into separate calls, even if the same edge
carries them. This is `"inputValueDistribution": "corresponding"`. It also
applies where branches meet. What you give the graph counts as one source
of values, even when you give it several.

Mind this in front of a step that changes something. If `small` and `large` both let a
refund through, this pays twice, and the call ends well:

```json
"nodes": {
  "small": { "operation": "keepSmall" },
  "large": { "operation": "keepLarge" },
  "pay": { "operation": "pay" }
},
"edges": [
  ["$input", "small"], ["$input", "large"], ["small", "pay"], ["large", "pay"],
  ["pay", "$output"]
]
```

If all values belong into one call, say so at the step:

```json
"pay": { "operation": "pay", "inputValueDistribution": "shared" }
```

Then there is one call at most. If its binding takes one value and two come, the graph
fails there, and nothing is paid. A step that takes several values gets all of them,
in no fixed order between the branches. It cannot tell from where a value came, so the
values have to say it themselves.

Before the first step, and in `--preflight`, `ob` names each step that can run more than
once. It gives a bound when it can.

No kind that comes with `ob` takes several values in one call yet, except a graph and a
binding that uses nothing of its input. So a step that needs the values of two branches
together needs a kind that you installed.

### Several values

Suppose `watch` gives a stream of events and `notify` takes one event. The
default would send the stream into a single call of `notify`, which cannot
take it. Where the kind says this in advance, `ob` refuses the graph before
its first step. To send a notification for every event, set
`inputValueDistribution` on the **receiving step**.

```json
{
  "nodes": {
    "watch": { "operation": "watch" },
    "notify": { "operation": "notify", "inputValueDistribution": "independent" }
  },
  "edges": [["$input", "watch"], ["watch", "notify"], ["notify", "$output"]]
}
```

Two equal events still give two calls. An array is one value. A notification
can go out while the stream is open, even if the stream later fails.

If the caller finishes without sending a value, an independent reminder step
sends no reminders. A caller-only step that clears a cache once can use the
default or `shared`. It runs once without a value, even if it has already
opened while waiting. With any incoming edge from another step, a delivery
is required. A silent filter cannot trigger a call just by finishing.
Apply this rule again inside each nested graph. A direct no-input call
still invokes the operation. Neither `null` nor `[]` means no input.

For a receiving call that is already taking input, the distribution also
determines when its input can end. All values due to it must reach it first.

- `independent` can finish the input after delivering its one value.
- `corresponding` waits for the call that gave those values to succeed.
- `shared` waits for all contributing calls to succeed and for there to be
  no more calls that can contribute.

For `$input`, what counts is that the caller has finished giving input
successfully. A pause in the stream does not end it.

**Earlier preview files.** `ob` refuses the old `each` member even when it
is false. Review the effects of every step before changing a file that
used it. Setting `independent` on a step only separates calls to that step.
To repeat the entire operation in order, have the caller invoke it again
after the previous call succeeds.

### When a kind does not say how many

For some bindings `ob` cannot tell before the call how many values they take or
give. An OpenAPI 3.2 operation can declare JSON and a stream for the same answer, and
a tool that you installed for another kind has no way to say it. JSON errors under
`default` count here too, because `default` also covers every success code that the
description does not list. Set `responseMedia` in the binding's data to say which type
the call reads. `ob` does not refuse such a graph. It holds the values back:

- For a step whose input behavior is unknown, `ob` gathers the values for a
  call before dispatch. An `independent` call has its input after one delivery.
- What a step gives reaches the next steps only once its call has ended well. You get
  it at once if nothing comes after that step but the output.

So a live stream stands still at such a step until a limit ends the graph. `ob` names
these steps before the first call, and in `--preflight`. `ob validate --kinds` names
them too.

## What you can rely on

- **A step can act before its producer finishes.** In particular, an
  `independent` step can start with the first value of a stream. A step
  that can take a live stream can also start before its input closes.
  A command with one optional argument may still take at most one value.
  For example, if its whole-value placement always supplies that argument, two
  values cannot fit. A lookup that can leave the argument out has a different
  effect. The runner uses what the selected binding establishes. An unknown
  limit can emerge after another step has acted. Check the call report
  before trying again.

  When several values form one complete request or command, the receiving
  step waits for its incoming edges. A failure on another incoming edge
  can still prevent the request or launch. This wait does not cross the
  boundary of an independent call.
- **Nothing is repeated** after a failure, a lost answer or a deadline. Only a
  request that a service rejected for its sign-in can be sent again, with a
  renewed one. That happens at most once in a call, and not after the graph has
  stopped. It still counts as one call, and `ob` says it with the step.
- **Everything is looked at first.** A missing sign-in, a missing program or a
  graph that leads back to itself ends the call before its first step. A missing
  sign-in is named last, once nothing else is in the way.
- **Several values for a step that takes one can show only during the run,** for
  example where two edges lead to a `shared` step. A branch may give no value, so `ob`
  cannot refuse such a graph beforehand. If both bring one, everything before that step
  has acted, and only then the graph fails. `ob validate --kinds` warns where two
  edges lead to such a step, but does not find every case.
- **One document for the whole run.** Each step uses the interface the graph
  read when it started. The next call reads the file again.
- **Each step uses its own sign-in,** the one that is stored for its source with
  `ob context set`. `--context` is refused for a graph. If a file or an OBI at a
  URL has changed what this graph or one of its steps does since you gave a sign-in,
  `ob` asks before the first step. That includes steps that send no sign-in, because
  one step can decide what the next one sends (`ob help sign-ins`).
- **Nothing private from an address.** From an address `ob` starts no program and
  calls nothing on this computer or in a private network, except the host and port
  that served it. If a step would, by a program, by the address in its URL or by a
  name that leads to such an address, `ob` refuses the graph before the first step.
  `ob` looks up each name once for that, for 5 seconds in all, and judges the
  address again when it connects. So a step can still end the graph after earlier
  ones have acted: where a name gave no answer or leads elsewhere by then, after a
  redirect, where the server comes from the value of another step, or where the name
  of the server that renews a stored sign-in leads inside (`ob help programs`).

## When something fails

The first failure ends the graph. Steps that are at work may take up to 30 more
seconds to end, because a payment that is on its way is better finished than cut
off. Input that breaks off, for example with a line that is no JSON, ends the graph
in the same way. No new call starts once `ob` sees the stop.

Ctrl-C and `--timeout` stop everything at once. A graph ends with `ERR_CANCELLED`
then, also if it had only waited so far. If a step had waited for a sign-in, the end
says so, and whether that step had sent anything.

`ob` names the step, says why, and lists what became of each step that began:

| It says | What that means |
| --- | --- |
| completed | The step ended well |
| had no effect | It was refused, or is known not to have done anything |
| may have acted | It failed or was stopped, and nobody knows how far it got |

A step that runs more than once can end differently each time. Then `ob` counts:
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
| `cause` | Why the graph ended. `graph`: the document or the graph is not valid. `supplier`: a step has no binding that `ob` can use. `loop`: a graph is inside itself. `several`: several values for a step that takes one. `call`: a step did not end well. `notTaken`: a step left a value unread. `input`: the input broke off. `cancelled`: somebody cancelled, or the graph around this one ended. `host`: `ob` did not let a step begin, for example because one of its limits was reached |
| `node` | The step, if one is concerned |
| `outcome` | With `call`: `refused`, `contextRequired` or `failed` |
| `identifier` | The error code of the step, if it had one |
| `data`, `reason` | What the step said when it ended, unchanged. For a step that is a graph, `data` is its own report |
| `needs` | What the step needs before it can be called. `nodes` leads to the step, from the outside in, and `description` is what its call said |
| `askedAgain` | The steps that asked their service a second time, after it had rejected a sign-in. One in a graph inside this one is written like `order/pay`, unless that graph has its own report here |
| `calls` | For each step that was called, how often it `completed`, had `noEffect` or `mayHaveActed`. A step that is not named was not called |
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

A graph can have 1,000 steps, with those of the graphs inside it, and 8 graphs inside
one another. At most 16 steps are at work at a time, those of the graphs inside it
included. If a step starts an `ob` of its own and that one runs a graph, that graph
has half as many, but never fewer than 2. These numbers are fixed. A graph that needs
more at once is refused before its first step. That can happen where many branches
with steps that take several values, or with graphs inside, lead to the same step, or
where many graphs stand side by side in a graph that another step follows. Let fewer
branches lead there, have fewer graphs side by side, or make several graphs of it and
call one after another. If a step's own `ob` is refused, call that graph directly.

`ob` looks at a graph for at most 2 minutes. If it has not been through all of it by
then, the call is refused, and no step has begun. If your own `--timeout` passes
during the look, the call was not sent either, and the exit status is 2.

The values that wait at the same time, in front of steps and for whoever reads the
output, can have 256 MiB in all. They are counted as JSON, and a value that waits in
front of two steps counts twice. If there would be more, the graph ends as after a
failure, and the report names the step. It names none if the values wait for the
reader of the output.

One run of a graph can make 10,000 calls. Those of the graphs inside it count too, and
so does the call of such a graph itself. An `independent` step can reach this
limit on a long stream. Repeatedly joining branches can also multiply calls.
The graph ends as after a failure, before the call that would exceed the
limit, and the report names the step.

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

- A run uses the document it started with.
- A limit ends the whole run, and not only what waits in it.
- A step whose service rejected its sign-in is asked once more if `ob` has another.
- `--context` is refused for a graph. Each step uses what is stored for its source.
- A node cannot say which binding it uses. If `ob` can call several bindings of an
  operation, the graph is refused, also if the document prefers one of them.
- The look at a graph may take 2 minutes, the whole run 24 hours, and steps at work
  get 30 seconds to end after another one failed.
- One run can make 10,000 calls.
- At most 64 values or 1 MiB wait in front of a step, unless it must have them all
  before it begins. Then whoever gives them waits.
  A larger value waits there alone. All values that wait can have 256 MiB.
- A failed step that only read something counts as one that may have acted, unless
  it is known not to have been carried out.
- There is no limit yet for how many graphs a step's program starts in all.
  `--timeout` covers the time.
