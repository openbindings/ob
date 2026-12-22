//! The route table, test code and not an API. Trusted code selects one
//! application's OBI, admitted once under ob's limits, and a table from
//! each exact key it serves to a value of its own closed type `K`. A
//! request's name, by key or alias, resolves in that OBI and routes to its
//! `K`. Nothing here calls an implementation: the caller matches `K` and
//! calls its own functions with their own payloads, so starting,
//! cancelling and failing stay theirs.
use ob_validate_host::{Refusal, admit};
use openbindings::ConformantDocument;

/// Why a selection is refused, in this order, before anything is routed.
#[derive(Debug, PartialEq, Eq)]
pub enum Setup {
    /// The OBI is not admitted under ob's limits, or does not conform.
    Obi(Refusal),
    /// The OBI declares no operation with this exact key. An alias is not one.
    NotAKey(&'static str),
    /// A key given twice. Two keys may share a `K`.
    Repeated(&'static str),
}

pub struct Routes<K> {
    obi: ConformantDocument,
    table: Vec<(&'static str, K)>,
}

impl<K: Copy> Routes<K> {
    /// Admit `obi` and check `table` against it, entry by entry, or refuse.
    pub fn select(obi: &[u8], table: &[(&'static str, K)]) -> Result<Self, Setup> {
        let obi = admit(obi).map_err(Setup::Obi)?;
        for (at, &(key, _)) in table.iter().enumerate() {
            if obi.operation(key).is_none() {
                return Err(Setup::NotAKey(key));
            }
            if table[..at].iter().any(|&(had, _)| had == key) {
                return Err(Setup::Repeated(key));
            }
        }
        let table = table.to_vec();
        Ok(Self { obi, table })
    }

    /// The `K` of the operation `name` identifies, by key or alias:
    /// `Missing`, then `Unknown`, then `Unserved`, as `Host::call`.
    pub fn route(&self, name: Option<&str>) -> Result<K, Refusal> {
        let name = name
            .filter(|name| !name.is_empty())
            .ok_or(Refusal::Missing)?;
        let operation = (self.obi.operation_identified_by(name))
            .ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
        (self.table.iter())
            .find(|(key, _)| *key == operation.key())
            .map(|&(_, routed)| routed)
            .ok_or_else(|| Refusal::Unserved(operation.key().to_owned()))
    }
}
