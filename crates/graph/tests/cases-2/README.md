# More cases for operation graphs

25 December 2026, last changed on 30 December, for the [seventh draft of the rules](../openbindings.operation-graph.md). 102 cases with 169 runs. They come after the [first ones](../cases/README.md). Where a case and the text differ, the text governs. Every supplier is scripted: nothing reaches a network, and no program is needed.

| File | About |
| --- | --- |
| [repaired.json](repaired.json) | Eight cases under their old names. **They take the place of the ones in the first folder** |
| [grouping.json](grouping.json) | Which values go into one call, with `shared` and without it, when the input of a call closes, nodes with several calls, what a call in a graph within waits for, and how to make a payment wait for checks |
| [places.json](places.json) | A host that can have only so many calls open together |
| [readers.json](readers.json) | A caller who does not read, and a host for which the case sets no limit |
| [stopping.json](stopping.json) | What is cancelled, what is left to end, and what does not begin any more |
| [unused.json](unused.json) | Answers that nobody uses, a graph that gives its caller nothing, a binding that leaves something out |
| [waiting.json](waiting.json) | Values that are held back because a fact is missing, what a limit of time may end, a second invocation after a refused sign-in, a graph in another document, a graph within that is at work when the outer one stops |
| [within.json](within.json) | A graph as the supplier of a node: how it compares with a service, what a stop and a cancelling do in it, and what is found in it before the first call. A graph that is within itself |
| [before.json](before.json) | What is found before the first call, facts about a binding, large numbers, what counts as chosen |

[CHANGES.md](CHANGES.md) says what is new and why. What follows is the whole format. New members are marked. OG-026 governs clean empty input, including a caller-only independent node.

## What a case holds

| Member | Meaning |
| --- | --- |
| `id`, `about`, `rules` | The main rules it is about |
| `tests` | **New.** On the case or on one run. `"pattern"`: the expected result shows [the execution pattern](../execution-pattern.md) or the settings of a host, and not the kind. [What a case tests](../README.md#what-a-case-tests) says how to judge such a run. Absent: the kind |
| `documents` | One or more OpenBindings documents, by name. A graph's source has the kind `openbindings.operation-graph@1`. Put the private kind string of your runner in its place |
| `suppliers` | The scripts. A binding of any other kind (`example.local@1`, `example.remote@1`) has the name of a script as its `data` |
| `runs` | One or more runs. They do not depend on one another |

### A script

| Member | Meaning |
| --- | --- |
| `takes` | What the kind says of this binding. `"one"`: at most one value in a call. `"many"`: several. `"none"`: it uses no input. Absent: the kind does not say |
| `usesInput` | **New.** `false`: the kind says that this binding uses no input, whatever `takes` says beside it |
| `gives` | `"one"`: at most one value in a call. `"each"`: at most one for each value it takes. `"many"`: the kind says that it gives a series, although it took at most one. Absent: the kind does not say, or says that only the answer decides |
| `acts` | `"close"`: it waits until its input has closed, then answers once to all values together. `"each"`: it answers to each value as it comes, and ends in success after its input has closed. `"first"`: it answers to the first value at once and ends, without looking at the others. If its input closes without a value, it ends in success |
| `answers` | The first entry that fits is used. If none fits, the runner has sent something wrong, and the case has failed |
| `effect` | `true`: count one effect each time it answers, unless the answer has `noEffect` |
| `needsContext` | Without context, the call ends in *context required* with this description, before it answers. The runner cannot learn it before the call |
| `saysTaken` | `true`: when the call ends, the runner is told how many values it took. **New:** a number. Then it says that it took so many, whatever it was handed |
| `saysNoMore` | `true`: as soon as the first value is handed to it, and before any step of its own, it says that it takes no more input |
| `leavesOut` | **New.** Members that the binding's own data does not hand on. `answers` sees each value without them. `calls` in a result names what the runner handed over, so with them |
| `pauseMs` | **New.** Milliseconds before each value that it gives, and before its end |
| `showsBeginning` | **New.** `true`: as soon as its input has closed, the runner can see that the script has begun its answer, before any value ([the pattern](../execution-pattern.md#4-slow-readers-and-waiting)). A runner that has no way to see such a thing leaves the run out. Absent: it cannot be seen |
| `refusesSignIn` | **New.** The service behind this script refuses the sign-in of so many invocations, one after the other, and carries nothing out for them. Whoever plays the case has another sign-in ready for each. A runner whose host never asks a supplier twice still plays these cases |
| `permitsAnother` | **New.** `true`: the kind says that what was refused was not carried out, and permits a further invocation, and it names no number. So there is one at most (OG-033). The refused invocation ends in *context required*. Absent: a condition of the kind for that is not met, and the invocation fails |
| `lingers` | **New.** Milliseconds for which the call stays open after it was cancelled. Then it ends, and says nothing about effects |

An answer:

| Member | Meaning |
| --- | --- |
| `to` | What it fits. For `"close"`, the list of all values, and with `anyOrder` in any order. Otherwise the one value. Absent: everything |
| `give` | The values given, in order |
| `giveNumbersTo` | In place of `give`: the numbers from 1 to this one |
| `giveSame` | In place of `give`: `true` gives the value back that it was handed |
| `asksFor` | In place of `give`: the script asks the same host for this binding, as a new request with the same values. If that request ends in success, so does the call, without a value. Otherwise the call fails |
| `end` | How the call ends after that: `refused`, `contextRequired`, `failed`, or `never` (it stays open until it is cancelled). Absent: success, for `"each"` after the last value. `refused` and `contextRequired` say by themselves that nothing was carried out (OG-035) |
| `reason`, `description`, `identifier`, `data` | What a refusal, a request for context or a failure carries. A refusal can have a `reason`, `data`, both or neither. Where they stand in the report, see [below](#how-these-cases-write-a-report) |
| `saysNoEffect` | `true`: with this end, the supplier says that nothing was carried out |

A script says nothing about effects when it is cancelled.

### A run

| Member | Meaning |
| --- | --- |
| `run` | The document and the binding that the caller asks for |
| `input` | The caller's values, in order. Then the input closes. With `"inputEnd": "breaksOff"` it breaks off instead |
| `choices` | What the host chose. `operations` name a binding of the document asked for, for all its nodes, also in graphs within. So do `nodes`, where a node of a graph within is written with the names that lead to it: `rest/draft`. No node in these cases has a `/` in its own name. `dependencies` name a document and a binding for a consumption point. The case description states the test host’s wiring. No graph member encodes that choice. A dependency of a document other than the one asked for is written `<document>/<key>` |
| `context` | The context that the caller gives for the run (OG-042). A runner that takes no context from callers leaves these runs out |
| `host` | What the host is like. `canActOn`: the only kinds besides graphs that the runner can act on. `levels`: how many graphs can be inside one another. `willNotCall`: scripts that the host will not call, for example because a consent was not given. `knownMissing`: context that is missing for a script, with its description. The last two are known before the first call. `facts`: what the host supplies about a script that does not say it (`takes`, `gives`). `waitAfterStop`: milliseconds after which calls that are still open are cut off. `requestsInside`: how many requests can be inside one another. The first one counts. `consentRefusedOnTheWay`: scripts for which the host asks for a consent just before the call, and the answer is no. `timeLimit`: milliseconds after which the host stops the run. **New:** `"own"`. The case sets no limit, and the host must have one by itself. Whoever plays the case asks the host how long it is, may ask for a short one, and waits a little longer than that. If the host cannot name one, the case has failed. A limit for what waits is enough. `waitLimit`: **new.** Milliseconds for which something in a run can wait (OG-032). It is not a limit for the run. `holds`: how many values the host can hold in one place. A runner without such a setting ignores it. `callsAtOnce`: how many calls of scripts can be open together. **New:** also numbers above 1. A runner that is never like that leaves these runs out. `callsInAll`: **new.** How many calls a run can make in all. The case that uses it has no graph within, because what else counts is for the host to decide (OG-045). A runner without such a limit leaves these runs out. `stored`: **new.** For each document, the context that the host has stored for its scripts. It gives a call that a graph makes the one of the document that holds this graph. `wholeInput`: **new.** `true`: the whole input of the caller is there before the run begins, and the host knows it. Absent: the host cannot know that, and the caller counts as open until the input has closed |
| `cancelAfterOutputs` | The caller cancels after so many values and takes no more |
| `goneAfterOutputs` | After so many values the caller goes away without a word, and the host does not keep the run. Whoever plays the case cuts the connection and does not tell the runner that this is a cancelling. No rule sets a time in which the host must notice it (OG-039). Wait for the cancelling as long as the host says that it needs, and at least ten seconds. Without a connection that can be cut, leave the run out. If nobody can be told the ending any more, compare only `calls`, `effects` and `cancelled` |
| `during` | While this script works, the host's document gets other data for one binding. Change it where the runner reads its documents, not in a copy that the runner was given at the start. A run that stops for that can also stop at another moment than the results show (OG-018). It never calls the new one |
| `afterwards` | **New.** After the run, the same host is asked for the same binding once more, with this `input` and nothing else. `expect` is the result of that second run alone. What was changed with `during` stays changed |
| `caller` | How the caller reads: `pauseMs` between two values, `beginsAfterMs`, or `neverReads`: nobody takes the values from the runner itself. It is not enough to take them and put them aside. `waitsForAnswer`: the caller gives the next value, and ends the input, only after getting one more value |
| `late` | These scripts take a step only when nothing else in the run can happen. Each value that a script gives, and its end, is a step of its own. If several of them could, the first in the list goes first. A pause of a few hundred milliseconds before each step does it, longer for each place in the list. It needs a runner that does not wait for one branch before it begins another |
| `expect` | The result, or a list of results that are all allowed |

### An expected result

| Member | Meaning |
| --- | --- |
| `end` | `success`, `refused`, `contextRequired`, `failed` or `cancelled` |
| `outputs` | The caller's values, in order, or `{"anyOrder": [...]}`. `{"numbersTo": n}`: the numbers from 1 to n. `{"beginningOfNumbersTo": n}`: any number of them from the start |
| `calls` | For each script, one entry for each of its calls: the values it was handed. Also `{"anyOrder": [...]}`, or `{"begin": [...]}` if more values can follow. The calls of one script can come in any order. **A script that is not named was not called** |
| `effects` | The counted effects. A script that is not named had none |
| `report` | What the report says (OG-036), in the [notation below](#how-these-cases-write-a-report). A runner can use another form. Whoever plays the case translates it: they may rename and rearrange, and add nothing that the runner did not say. A report that says it is not complete is compared only in what it holds. Absent: not compared |
| `nodeMayBeNamed` | The report can also have a `node` |
| `maybeCalls` | These scripts can have been called or not. Do not compare their calls |
| `callsAtMost`, `effectsAtMost` | The largest numbers allowed. `calls` and `effects` are then absent |
| `named` | **New.** The nodes that the runner named to the host before the first call, because it is not known what their bindings take or give ([the pattern](../execution-pattern.md#2-before-the-first-call)). A runner that does not name them has not failed. A node in a graph within is written with the names that lead to it: `order/check`. In any order. Absent: not compared |
| `invocations` | **New.** For each script with `refusesSignIn`, how many invocations reached it. Two that count as one call (OG-033) are one entry in `calls` |
| `openAtMost` | **New.** At no moment were more calls of scripts open than this. A call is open from its beginning until it has ended, also while it lingers. A graph within is not counted |
| `cancelled` | Of each of these scripts, at least one call was cancelled. A script that is still at work after the run has ended is a mistake |
| `varies` | Leave these nodes out when you compare the report's `calls` and `within`. If nothing is left in one of them, that is the same as its being absent |
| `needs` | For `contextRequired`: the names of the nodes, from the outside in, and the description |
| `gotContext` | For each script, the context that each of its calls got, `null` for none |

Compare JSON values, not text. One case holds a number that does not fit into a double.

### How these cases write a report

This is a notation, and no rule for runners. The kind says what a caller can learn (OG-036): what stopped the run, at which node, what a call ended with, and what became of the calls. How that is written is open. A report is an object with these members:

| Member | Present | Value |
| --- | --- | --- |
| `cause` | Always | A word for what stopped the run, from [the pattern](../execution-pattern.md#8-what-a-report-says). Translate the words of your runner into it |
| `node` | For `supplier`, `loop`, `several`, `call`. For `notTaken` and `host`, if a node is concerned | The name of a node of this graph |
| `outcome` | For `call` | `"refused"` or `"contextRequired"` as in OG-035. `"failed"`: every other end |
| `identifier` | For `call`, if the call ended with one | That string, unchanged |
| `data` | For `call` with the outcome `refused` or `failed`, if the call ended with data or with a reason | That JSON value, unchanged. If it has both, the data |
| `reason` | If the call has both | The reason, unchanged |
| `needs` | For `call` with the outcome `contextRequired` | An object. `nodes` is a list: the node's name and, if its call was itself a graph, the names within, from the outside in. `description` is what the call said, unchanged |
| `askedAgain` | If a supplier was asked a second time (OG-033), and the runner tells it | An array of the nodes concerned. The kind does not ask for it, so its absence is no failure |
| `within` | If the graph of a node was open when this run stopped or was cancelled, and gave a report | An array of `{"node": ..., "report": ...}`, one for each such call, in any order. The report in `data` is not repeated |
| `calls` | If a call began | An object. Its member names are the nodes that were called. Each value is an object with the words of OG-035 and how often each applies, without those that are 0. |

If the call was itself a graph, its own report is in `data`. It has the form of whoever carried out that graph, and is translated in the same way. If that graph ended in *context required*, it has no report, and `needs` names the inner node. What was wrong in a graph within, found before the first call, is written as if the inner graph had been called and had refused. `calls` is then absent, since none was made.

## Where a runner can differ and still be right

- `left-to-end-because-it-takes-no-more` shows what a runner SHOULD do (OG-033). One that cancels the payment differs, and has to say why.
- With `callsAtOnce` of 2 or more, two hosts can judge differently whether the places are enough (OG-046). A more careful one may refuse beforehand with the cause `host` where a case expects that the run begins, however the run then ends. It has to say so. It may not begin and then stop on the way.
- A runner that takes no context, or has no way to be told something that a run needs, leaves that run out and names it.

## What these cases do not show

- They were written by the author of the text, and played by a simulation of the same author: random orders, no clock, no connection. There a lingering call, a limit of time and a caller who goes away exist only in a simple form. It has not played the three in [unused.json](unused.json), which came later.
- Those in [waiting.json](waiting.json) were played by a second small simulation, in random orders and with time counted in steps. Each fault that was put into it on purpose was noticed by at least one case.
- Those in [grouping.json](grouping.json) were played by a fourth simulation, written from the seventh draft, in random orders and without a clock. It also played 199 other runs of both folders, among them 15 of the 24 in [within.json](within.json). It does not count places or calls.
- That a runner documents a limit for a run that delivers has no case. Neither has a live answer that falls silent for ever: no rule ends such a run.
- What a host does if it loses places while a run is at work has no case. A host that counts its own places never gets there.
- The other nine runs in [within.json](within.json) were only read: those of `no-supplier-within`, `a-sign-in-known-to-be-missing-within`, `a-circle-that-the-host-chose`, `supplier-replaced-within-before-it-begins`, `a-wrong-name-in-the-context-within` and `a-circle-of-edges-within`. So was `supplier-replaced-between-two-calls-of-one-node`.
