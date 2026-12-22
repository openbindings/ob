//! The trial host, test code and not an API. Trusted code selects one
//! application's OBI, admitted once under ob's limits, and associates each
//! operation it serves, by exact canonical key, with a variant of its own
//! type `K`; one implementation `run` takes the variant. `K` is a tag, not
//! compared: one variant may serve several keys, a key only one. A request
//! names an operation by key or alias: the selected OBI resolves the name,
//! the association routes it, and the control, apart from the payload, is
//! checked before `run` is called. Nothing here names an application or an
//! operation, applies a schema, retries or falls back.
use ob_validate_host::{Refusal, admit};
use openbindings::ConformantDocument;
use openbindings_kind_description::CancellationToken;

/// Why a selection is refused. `select` never calls `run`, so each is
/// decided before any implementation or provider is asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Setup {
    /// The OBI is not admitted under ob's limits, or does not conform.
    Obi(Refusal),
    /// Nothing is associated.
    Unassociated,
    /// The selected OBI declares no operation with this exact key. An alias
    /// is not a key, so no alias the OBI declares can move an association.
    NotAKey(&'static str),
    /// The same key associated again, whether or not with the same
    /// implementation. One implementation for several keys is no refusal.
    Duplicate(&'static str),
}

/// A served request's logical result, kept apart from the implementation's
/// own value.
pub enum Served<A> {
    /// The control was cancelled before `run` was called, so nothing ran.
    NotStarted,
    /// `run` was called once; its value, unchanged.
    Ran(A),
}

/// One selected application: its OBI, admitted once, the keys served, and
/// the one implementation of them all.
pub struct Host<K, R> {
    obi: ConformantDocument,
    served: Vec<(&'static str, K)>,
    run: R,
}

impl<K: Copy, R> Host<K, R> {
    /// Admit `obi` and check every association against it, or refuse.
    pub fn select(obi: &[u8], associations: &[(&'static str, K)], run: R) -> Result<Self, Setup> {
        let obi = admit(obi).map_err(Setup::Obi)?;
        if associations.is_empty() {
            return Err(Setup::Unassociated);
        }
        let mut served: Vec<(&'static str, K)> = Vec::new();
        for &(key, implementation) in associations {
            if obi.operation(key).is_none() {
                return Err(Setup::NotAKey(key));
            }
            if served.iter().any(|&(had, _)| had == key) {
                return Err(Setup::Duplicate(key));
            }
            served.push((key, implementation));
        }
        Ok(Self { obi, served, run })
    }

    /// The work of the operation `name` identifies, by key or alias, for
    /// `payload` as given, under `control`. Refused at once, with nothing
    /// started, unless the operation is served. The work is lazy: `run` is
    /// called at its first poll, and not at all if `control` is cancelled by
    /// then or the work is dropped unpolled. Once called, only `run`
    /// observes `control`; it is not called again, and nothing else is
    /// called in its place.
    pub fn serve<'h, P, A>(
        &'h self,
        name: Option<&str>,
        payload: P,
        control: CancellationToken,
    ) -> Result<impl Future<Output = Served<A>> + use<'h, K, R, P, A>, Refusal>
    where
        R: AsyncFn(K, P, CancellationToken) -> A,
    {
        let implementation = self.resolve(name)?;
        Ok(async move {
            if control.is_cancelled() {
                return Served::NotStarted;
            }
            Served::Ran((self.run)(implementation, payload, control).await)
        })
    }

    /// The implementation the operation `name` identifies is associated
    /// with: `Missing`, then `Unknown`, then `Unserved`, as `Host::call`.
    fn resolve(&self, name: Option<&str>) -> Result<K, Refusal> {
        let name = name
            .filter(|name| !name.is_empty())
            .ok_or(Refusal::Missing)?;
        let operation = (self.obi.operation_identified_by(name))
            .ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
        (self.served.iter())
            .find(|(key, _)| *key == operation.key())
            .map(|&(_, implementation)| implementation)
            .ok_or_else(|| Refusal::Unserved(operation.key().to_owned()))
    }
}
