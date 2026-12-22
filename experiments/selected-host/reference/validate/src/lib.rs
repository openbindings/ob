//! A comparative experiment over one native implementation: judge one OBI
//! document as `ob validate` does, served by a thin CLI and a one-shot
//! loopback HTTP host in two designs.
//!
//! Every module carries one label so lines can be counted by role:
//!
//! - `[NATIVE]` the operation itself, identical for both designs.
//! - `[SHARED]` host policy and plumbing both designs reuse unchanged:
//!   configuration, the application OBI, conversions, CLI and HTTP I/O.
//! - `[DIRECT]` design A: each host wires the SDK itself.
//! - `[REUSABLE]` design B: one small service the hosts call.
//! - `[CHECK]` the differential check against an external `ob`.
pub mod a;
pub mod b;
pub mod differential;
pub mod native;
pub mod shared;
