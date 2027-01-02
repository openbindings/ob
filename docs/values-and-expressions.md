# Fixed values and expressions

Use JSON Literal for a fixed answer such as opening hours. Use standalone JSONata for a calculation. Both support checking and invocation. Both work locally without credentials or a running service.

Save this as `price.obi.json`.

```json
{
  "openbindings": "0.2.0",
  "operations": {"quote": {}, "total": {}, "example": {}},
  "sources": {
    "saved": {"kind": "local.json-literal.r1"},
    "expressions": {"kind": "local.jsonata.r2"},
    "steps": {"kind": "local.operation-graph.r1"}
  },
  "bindings": {
    "fixed": {"operation": "quote", "source": "saved", "data": {"price": 6, "units": 2}},
    "calculate": {"operation": "total", "source": "expressions", "data": "price * units"},
    "together": {
      "operation": "example", "source": "steps",
      "data": {
        "nodes": {"read": {"operation": "quote"}, "multiply": {"operation": "total"}},
        "edges": [["$input", "read"], ["read", "multiply"], ["multiply", "$output"]]
      }
    }
  }
}
```

```sh
ob validate price.obi.json --kinds
ob invoke price.obi.json quote --no-input -F json
ob invoke price.obi.json total --input '{"price":5,"units":2}' -F json
ob invoke price.obi.json example --input '{}' -F json
```

The first call returns the saved object. The second returns 10. The graph passes the saved object to the same calculation and returns 12. Use `ob kind` to inspect the providers available in your installation.

A fixed answer can be any one JSON value, including null or an array. Supplying input does not change it. For the calculation, one array is one root. To add 2 and 3, set the expression to `$sum($)` and supply `--input '[2,3]'`. A second input in the same call is refused even for a constant expression. A graph can use independent delivery for a separate calculation per occurrence.

An expression runs once after clean input completion. With `--frames` a missing field produces a successful completion without an output. An explicit null produces an output and then completion. Syntax can be checked in advance. Evaluation can still fail. An error from the expression means the calculation failed without an effect of its own. Earlier actions elsewhere in a graph may already have happened. Handle authored error text as potentially private.

JSONata 2.2.2 uses binary64 numbers from the start of an evaluation. Give the expression `id` the object `{"id":9007199254740993}` and it returns `9007199254740992`. Keep such an ID on an exact path through a fixed value, a graph edge or native placement. Check both the value and the receiver before migrating an older expression.

Each evaluation has its own input view. With `{"L":[]}`, the expression `($$.L{"k":1};$count($$.L))` returns 1. The private slot introduced by grouping contains an undefined value. It cannot be handed to a caller as JSON null. A fresh call on the original input with `$count(L)` returns 0.

## Base64 input and failures

For `$base64encode`, standalone JSONata uses the browser behavior of JSONata 2.2.2. Each UTF-16 code unit must be between 0 and 255. The string `"¬"` encodes as `"rA=="`. Encoding `"€"` fails when the expression reaches that call. Check older Node examples for truncation before using their results as identifiers.

Preflight can establish that the expression is callable. It cannot promise that the value will encode. In a pipeline that records a request, encodes a value and then sends it, a rejected character can leave the request recorded and prevent the send. Check the completed steps before retrying. Read a failure with `messageOmitted: true` as an authored error whose text could not be carried. An implementation limit leaves the expression's result unknown.
