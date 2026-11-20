//! Acquire per-user delegate advertisements only for commands that need a provider.
use crate::{install, kinds, obi::Problem};
pub(crate) fn registry() -> Result<kinds::Registry, Problem> {
    installed(None)
}
/// Ask only the delegates registered for one job: a command that only
/// pulls, or only invokes, has no use for the others' answers.
pub(crate) fn registry_for(job: &'static str) -> Result<kinds::Registry, Problem> {
    installed(Some(job))
}
fn installed(job: Option<&str>) -> Result<kinds::Registry, Problem> {
    install::runtime()?.block_on(async {
        let (registry, _) = install::resolve::installed(kinds::registry(), job).await?;
        Ok(registry)
    })
}
