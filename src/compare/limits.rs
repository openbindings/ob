//! ob's own limit on a comparison. A module of the library, since the
//! built-in kind compares schemas too, and the binary's commands use it.
use openbindings_schema_comparison::ComparisonLimits;

/// The work one comparison may do, a count and not a time, so documents get
/// one answer on every machine (choice 77); the SDK sets none of its own.
/// Nine times what the largest real document measured needs when every
/// schema of its next version differs (154 operations, 729 KB, 107 million),
/// and above a small document of 24 doublings, which needs 900 million: one
/// of 40 would otherwise never end.
pub const MAX_WORK: usize = 1_000_000_000;

/// The limits of every comparison ob makes: compat's, a merge's, a pull's
/// judgments, delegate admission's and the built-in kind's.
pub fn limits() -> ComparisonLimits {
    let mut limits = ComparisonLimits::default();
    limits.max_work = Some(MAX_WORK);
    limits
}
