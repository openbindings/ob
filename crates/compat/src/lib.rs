//! What ob decides of two documents, short of reading, wording and exit
//! status: the limits of the schema comparisons it makes itself, what a
//! slot's comparison decides, whether a candidate serves a dependency another
//! document declares ([dependency]), in which role each operation is checked
//! ([roles]), and what differs between two documents ([changes]). It links
//! the SDK alone, so a host with no terminal, argument parser or async
//! runtime can take the same answers.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use openbindings_schema_comparison::{Comparison, ComparisonFailure, ComparisonLimits, Verdict};

pub mod changes;
pub mod dependency;
pub mod roles;

/// The work one comparison may do, a count and not a time, so documents get
/// one answer on every machine (choice 77); the SDK sets none of its own.
/// Nine times what the largest real document measured needs when every
/// schema of its next version differs (154 operations, 729 KB, 107 million),
/// and a bound on the documents whose comparison grows out of proportion:
/// 2,000 variants in one order against 2,000 in another pass it.
pub const MAX_WORK: usize = 1_000_000_000;

/// The limits of each comparison ob makes itself: compat's, a merge's, a
/// pull's judgments and delegate admission's. They do not reach a kind's own
/// comparisons: the built-in OpenAPI kind compares schemas during a pull under
/// limits its package sets, and some of those comparisons have no work limit.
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
