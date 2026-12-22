//! [DIRECT] Design A: each host wires the SDK itself. The CLI and the HTTP
//! host each admit the application OBI, match the implementations to its
//! operations and resolve the requested operation, with the same decisions
//! and messages written out in both (marked `DECISION` where they repeat).
pub mod cli;
pub mod http;
