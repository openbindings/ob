//! What leads from outside a runtime to the operations of a registration, and
//! when a new one may. Values alone, as in [super::registration]: how an
//! address is written, and which of them the runtime keeps for itself, is the
//! runtime's to say.
use serde::{Deserialize, Serialize};

pub(crate) trait Address {
    /// Whether what one address receives the other could receive too.
    fn overlaps(&self, other: &Self) -> bool;
}

/// One address of a registration. It gives no permission, and an operation
/// without one is not protected by that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Exposure<A> {
    pub address: A,
    /// The operation's exact key. None for every operation the accepted
    /// document has, each at a place below the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
}

/// Why a proposed exposure is not accepted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Conflict<'a, A> {
    /// The runtime keeps the address for itself.
    Reserved(&'a A),
    /// Another accepted or proposed exposure overlaps it.
    Overlaps(&'a A, &'a Exposure<A>),
}

/// What stands in the way of `proposed` beside every exposure the runtime has
/// accepted, of any registration. They are accepted together or not at all.
pub(crate) fn conflicts<'a, A: Address>(
    accepted: &[&'a Exposure<A>],
    reserved: impl Fn(&A) -> bool,
    proposed: &'a [Exposure<A>],
) -> Vec<Conflict<'a, A>> {
    let mut found = Vec::new();
    for (at, new) in proposed.iter().enumerate() {
        if reserved(&new.address) {
            found.push(Conflict::Reserved(&new.address));
        }
        let others = accepted.iter().copied().chain(&proposed[..at]);
        found.extend(
            others
                .filter(|other| new.address.overlaps(&other.address))
                .map(|other| Conflict::Overlaps(&new.address, other)),
        );
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address of another kind of runtime than ob: one number of a range.
    #[derive(Debug, PartialEq, Eq)]
    struct Range(u8, u8);
    impl Address for Range {
        fn overlaps(&self, other: &Self) -> bool {
            self.0 <= other.1 && other.0 <= self.1
        }
    }
    fn at(from: u8, to: u8) -> Exposure<Range> {
        Exposure {
            address: Range(from, to),
            operation: None,
        }
    }

    #[test]
    fn every_conflict_is_found_and_order_decides_nothing() {
        let (low, high) = (at(0, 4), at(10, 14));
        let reserved = |range: &Range| range.overlaps(&Range(20, 29));
        for accepted in [[&low, &high], [&high, &low]] {
            assert_eq!(conflicts(&accepted, reserved, &[at(5, 9)]), []);
            for (proposed, count) in [
                (at(4, 5), 1),
                (at(0, 4), 1),
                (at(3, 11), 2),
                (at(20, 20), 1),
                (at(14, 25), 2),
            ] {
                let proposed = [proposed];
                let found = conflicts(&accepted, reserved, &proposed);
                assert_eq!(found.len(), count, "{found:?}");
            }
        }
        // Those proposed together must fit each other too.
        let together = [at(5, 6), at(6, 7)];
        assert_eq!(
            conflicts(&[&low], reserved, &together),
            [Conflict::Overlaps(&Range(6, 7), &together[0])]
        );
    }
}
