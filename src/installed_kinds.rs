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
/// The registry for one job, for a command already running asynchronously:
/// ob invoke asks its delegates under the call's deadline.
pub(crate) async fn registry_within(job: &'static str) -> Result<kinds::Registry, Problem> {
    asked(Some(job)).await
}
fn installed(job: Option<&str>) -> Result<kinds::Registry, Problem> {
    install::runtime()?.block_on(asked(job))
}
/// A delegate that cannot be asked is skipped with a warning naming it and
/// why, whichever command asked (ob delegate jobs prints the rule).
async fn asked(job: Option<&str>) -> Result<kinds::Registry, Problem> {
    let (registry, warnings) = install::resolve::installed(kinds::registry(), job).await?;
    let mut err = std::io::stderr().lock();
    for warning in warnings {
        let _ = crate::output::diagnostic(&mut err, "warning", warning);
    }
    Ok(registry)
}
