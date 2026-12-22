//! Experiment only: not a public API. A generic host that resolves one
//! exposure from trusted config against a conformant OBI and runs its fixed
//! local provider over bounded POSIX pipes.
#![forbid(unsafe_code)]

pub mod config;
pub mod pipe;
pub mod registry;

/// Exit status for every host-side failure (setup, limits, timeout, broken output).
pub const HOST_FAILURE: i32 = 125;
