//! ob's own limit on a comparison. A module of the library, since the
//! built-in kind compares schemas too, and the binary's commands use it.
//! The numbers are `ob_compat`'s, re-exported unchanged, so compat and an
//! in-process consumer of `ob compat --dependency` compare under one limit.
pub use ob_compat::{MAX_WORK, limits};
