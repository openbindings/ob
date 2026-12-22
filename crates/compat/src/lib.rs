//! What ob decides of two documents, short of reading, wording and exit
//! status: the limits of every schema comparison it makes, what a slot's
//! comparison decides, whether a candidate serves a dependency another
//! document declares ([dependency]), and what differs between two documents
//! ([changes]). ob links it on its compare path
//! (`openbindings_cli::comparison`, `src/compare`), and so does an
//! in-process consumer (crates/compat-host).
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use openbindings_schema_comparison::{Comparison, ComparisonFailure, ComparisonLimits, Verdict};

pub mod changes;
pub mod dependency;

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

/// What the SDK's comparisons of one pair of operations' slots decide
/// together: compatible where none was compared, and otherwise the SDK's
/// collapse of each, where one that failed (at [MAX_WORK], or at a schema
/// ob does not fetch) decides nothing, so is indeterminate, never
/// incompatible.
pub fn verdict<'r>(
    slots: impl IntoIterator<Item = &'r Result<Comparison, ComparisonFailure>>,
) -> Verdict {
    slots
        .into_iter()
        .fold(Verdict::Compatible, |verdict, slot| {
            let decided = slot
                .as_ref()
                .map_or(Verdict::Indeterminate, |c| c.verdict());
            Verdict::collapse([verdict, decided])
        })
}
