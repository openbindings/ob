//! Acquire per-user delegate advertisements only for commands that need a provider.
use crate::{install, kinds, obi::Problem};
pub(crate) fn registry() -> Result<kinds::Registry, Problem> {
    installed(None, None)
}
/// Ask only the delegates registered for one job: a command that only
/// pulls, or only invokes, has no use for the others' answers.
pub(crate) fn registry_for(job: &'static str) -> Result<kinds::Registry, Problem> {
    installed(Some(job), None)
}
/// The registry for a command that consults only the `wanted` kinds: a delegate whose
/// answer cannot change which provider serves any of them is not asked, so
/// one that cannot be reached costs nothing there (ob delegate --help
/// gives the rule). The registry answers for those kinds alone.
pub(crate) fn registry_for_kinds(
    job: Option<&'static str>,
    wanted: &[String],
) -> Result<kinds::Registry, Problem> {
    installed(job, Some(wanted))
}
/// [registry_for_kinds] for a run that prints no warnings (-q, R11): a
/// delegate that cannot be asked is skipped without one.
pub(crate) fn quiet_registry_for_kinds(
    job: Option<&'static str>,
    wanted: &[String],
) -> Result<kinds::Registry, Problem> {
    let builtin = kinds::registry();
    install::runtime()?
        .block_on(install::resolve::installed(builtin, job, Some(wanted)))
        .map(|(registry, _warnings)| registry)
}
/// The registry for one job and the kinds a command consults, for a
/// command already running asynchronously: ob invoke asks its delegates
/// under the call's deadline.
pub(crate) async fn registry_within(
    job: &'static str,
    wanted: &[String],
) -> Result<kinds::Registry, Problem> {
    asked(Some(job), Some(wanted)).await
}
/// What ob kind <kind> consults: the registry, with every registered
/// delegate asked, and what ob would use for pull and invoke on the kind.
/// A delegate that cannot be asked is skipped with a warning naming it and
/// why, and whether it might have ranked above the provider chosen.
pub(crate) fn survey(
    kind: &str,
) -> Result<(kinds::Registry, Vec<install::resolve::Choice>), Problem> {
    let (registry, jobs, warnings) =
        install::runtime()?.block_on(install::resolve::survey(kinds::registry(), kind))?;
    let mut err = std::io::stderr().lock();
    for warning in warnings {
        let _ = crate::output::diagnostic(&mut err, "warning", warning);
    }
    Ok((registry, jobs))
}
/// The kinds the sources of a document name, each once: what a command
/// over the document consults, for [registry_for_kinds].
pub(crate) fn source_kinds(document: openbindings::JsonRef<'_>) -> Vec<String> {
    let mut kinds: Vec<String> = document
        .get("sources")
        .and_then(|sources| sources.members())
        .into_iter()
        .flatten()
        .filter_map(|source| Some(source.value.get("kind")?.as_str()?.to_owned()))
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}
fn installed(job: Option<&str>, wanted: Option<&[String]>) -> Result<kinds::Registry, Problem> {
    install::runtime()?.block_on(asked(job, wanted))
}
/// A delegate that cannot be asked is skipped with a warning naming it and
/// why, whichever command asked (ob delegate --help states the rule).
async fn asked(job: Option<&str>, wanted: Option<&[String]>) -> Result<kinds::Registry, Problem> {
    let (registry, warnings) = install::resolve::installed(kinds::registry(), job, wanted).await?;
    let mut err = std::io::stderr().lock();
    for warning in warnings {
        let _ = crate::output::diagnostic(&mut err, "warning", warning);
    }
    Ok(registry)
}
