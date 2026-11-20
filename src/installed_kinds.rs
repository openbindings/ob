//! Acquire per-user delegate advertisements only for commands that need a provider.
use crate::{install, kinds, obi::Problem};
pub(crate) fn registry() -> Result<kinds::Registry, Problem> {
    install::runtime()?.block_on(async {
        let (registry, _) = install::resolve::installed(kinds::registry()).await?;
        Ok(registry)
    })
}
