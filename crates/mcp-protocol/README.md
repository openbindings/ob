# Native MCP in Rust

This workspace library supports the 2025-11-25 and 2026-07-28 editions. The
client and server work with exact JSON and host callbacks. The library has
no document, binding or invocation dependency. It supplies protocol behavior
for the interactions implemented here. Extension support, available tools,
allowed destinations and the caller's permissions still need explicit review.

## As a client

1. Supply a `link::Link` and create a `link::Session` using a fresh
   `common::Common` for each distinct session. The `native` feature enables
   `stdio::PipeLink` for a pair of streams and `stdio::StdioConnector` for
   hosts choosing to launch a permitted process. The HTTP bridge supplies
   the same link over the separate Streamable HTTP engine.
2. Call `agree::settle` with allowed editions and deadlines. Check the
   server's capabilities before making a request. `client::list_tools`
   follows cursors, returning whole pages and whether the list was complete.
3. Select a `request::Method` and check the method, parameters and
   capabilities for that peer. Use `wire::request_params` with the session's
   introduction and offers. `Session::ask_within` distinguishes a result, a
   JSON-RPC error, link failure and elapsed deadline. Hosts needing progress
   and intermediate events use `send` and `next` directly.
4. Use `response::classify` to distinguish an intermediate request, failed
   tool result and success. A host with an applicable tool declaration can
   use `output::OutputSchema::check_with` on a successful result, passing
   a work check and its schema evaluator. Check the entire structured
   result before selecting fields. Reading errors, cancellation, unresolved
   schema references and explicit schema mismatches have different meanings.
   A lost reply does not establish that a request had no effect.

## As a server

Provide a `server::Catalog` with distinct names, validated declarations
and an argument mapping. A vector of `server::Declaration` values keeps
the original arguments. The host validates the tool schemas and argument
values. Use `opening::Opening::revision` and `answer` on a parsed message
under the current session. Apply the same host visibility rule to listing
and calling. The host handles transport framing and owns session state,
visibility, authorization and the actual work. Only `Decoded::Invoke`
yields work for the host to consider. Answer malformed or unknown calls
before starting any work. The catalog alone grants nobody access.

`tasks::Tasks` tracks server tasks for the 2025-11-25 edition, pending
requests and cancellation. The host supplies identifiers and a clock and
must signal a running job to stop. A late success cannot replace a cancelled
task. The newer edition's tasks extension is unsupported. Consult
`server::after_signal` for the different effects of stream closure and
explicit cancellation under each edition and transport.

The source files are copied with byte checks under `crates/mcp-copies.sha256`.
The tests under `tests/` run without a process or network.
