//! Acquire per-user delegate advertisements only for commands that need a provider.
use crate::{
    install::{self, resolve::Need},
    kinds::{self, Destination},
    network::address::HandedOut,
    obi::Problem,
    output::{Warning, Warnings},
    text,
};
use std::collections::BTreeMap;
pub(crate) fn builtins() -> kinds::Registry {
    // A test can have its own kinds where ob would find only these.
    #[cfg(test)]
    if let Some(kinds) = crate::service_cases::builtins() {
        return kinds;
    }
    shipped()
}
/// The kinds that this ob has itself.
pub(crate) fn shipped() -> kinds::Registry {
    let mut registry = kinds::registry_with_openapi(crate::openapi_transport::Native::default());
    kinds::register_usage(&mut registry, crate::programs::Local);
    kinds::register_mcp(&mut registry, crate::mcp_transport::Remote::default());
    crate::service::register_graphs(&mut registry);
    kinds::register_literal(&mut registry);
    kinds::register_jsonata(&mut registry);
    registry
}

pub(crate) fn registry(warnings: &Warnings) -> Result<kinds::Registry, Problem> {
    installed(Need::Descriptor, None, warnings)
}
/// Ask only the delegates registered for one job: a command that only
/// pulls, or only invokes, has no use for the others' answers.
pub(crate) fn registry_for(
    job: &'static str,
    warnings: &Warnings,
) -> Result<kinds::Registry, Problem> {
    installed(Need::Job(job), None, warnings)
}
/// The registry for a command that consults only the `wanted` kinds: a delegate whose
/// answer cannot change which provider serves any of them is not asked, so
/// one that cannot be reached costs nothing there (ob provider --help
/// gives the rule). The registry answers for those kinds alone.
pub(crate) fn registry_for_kinds(
    job: Option<&'static str>,
    wanted: &[String],
    warnings: &Warnings,
) -> Result<kinds::Registry, Problem> {
    let need = job.map_or(Need::Descriptor, Need::Job);
    installed(need, Some(wanted), warnings)
}
/// The registry for one job and the kinds a command consults, for a
/// command already running asynchronously: ob invoke asks its delegates
/// under the call's deadline.
pub(crate) async fn registry_within(
    job: &'static str,
    wanted: &[String],
    warnings: &Warnings,
) -> Result<kinds::Registry, Problem> {
    asked(Need::Job(job), Some(wanted), warnings).await
}
/// What ob kind <kind> consults: the registry, with every registered
/// delegate asked, and what ob would use for pull and invoke on the kind.
/// A delegate that cannot be asked is skipped with a warning naming it and
/// why, and whether it might have ranked above the provider chosen.
pub(crate) fn survey(
    kind: &str,
    warnings: &Warnings,
) -> Result<(kinds::Registry, Vec<install::resolve::Choice>), Problem> {
    let (registry, jobs, found) =
        install::runtime()?.block_on(install::resolve::survey(builtins(), kind))?;
    for warning in found {
        warnings.warn(warning);
    }
    Ok((registry, jobs))
}
/// The kinds the sources of a document name, each once: what a command
/// over the document consults, for [registry_for_kinds].
pub(crate) fn source_kinds(document: &openbindings::ConformantDocument) -> Vec<String> {
    // A source occurrence can be a reference. Consult the same terminal
    // that the descriptor check will see, even for local fragments.
    let mut kinds: Vec<_> = document
        .sources()
        .into_iter()
        .flatten()
        .map(|source| source.kind().into_owned())
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}
/// Where the calls of each source go that a binding uses, by its key, as far as
/// a built-in kind can tell without the network.
pub(crate) fn reach(
    builtins: &kinds::Registry,
    document: &openbindings::ConformantDocument,
) -> BTreeMap<String, kinds::Reach> {
    let mut used: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for binding in document.bindings().into_iter().flatten() {
        let data = used.entry(binding.source_key().into_owned()).or_default();
        data.extend(binding.data());
    }
    let reach = |(key, bindings): (String, Vec<openbindings::JsonValue>)| {
        let source = document.source(&key).expect("a binding's source");
        let bindings: Vec<_> = bindings.iter().map(openbindings::JsonValue::view).collect();
        let provider = builtins.for_invoke(&source.kind());
        let told = |provider: &kinds::Provider| {
            provider.reach(source.value().get("data"), Some(&bindings))
        };
        (key, provider.map_or_else(Default::default, told))
    };
    used.into_iter().map(reach).collect()
}
/// The sources that ob does not call for an interface read from the address `argument`,
/// as far as the document shows that, for a command that calls nothing itself.
pub(crate) fn barred(
    document: &openbindings::ConformantDocument,
    by: Option<&HandedOut>,
    argument: &str,
) -> Option<Warning> {
    let by = by?;
    let sources = reach(&builtins(), document);
    let why = |(source, reach): (&String, &kinds::Reach)| {
        let judge = |to: &Destination| match to {
            Destination::Program { .. } => Some("runs a program".to_owned()),
            Destination::Address(to) => {
                let url = url::Url::parse(to.url.as_deref()?).ok()?;
                let origin = url.origin().ascii_serialization();
                let unless = match to.template {
                    Some(_) => " unless its context chooses another",
                    None => "",
                };
                by.bars(&url)
                    .map(|why| format!("calls {origin}{unless}, an address {why}"))
            }
            Destination::SignIn(_) | Destination::UnreadSignIn(_) => None,
        };
        let is_call =
            |to: &&Destination| matches!(to, Destination::Program { .. } | Destination::Address(_));
        // One that a caller can reach in another way is not barred as a whole.
        let all: Option<Vec<_>> = (reach.to.iter().flatten().filter(is_call))
            .map(judge)
            .collect();
        let first = all?.into_iter().next()?;
        Some(format!("{} {first}", text::excerpt(source)))
    };
    let lines: Vec<_> = sources.iter().filter_map(why).collect();
    let first = lines.first()?;
    let more = match lines.len() - 1 {
        0 => String::new(),
        1 => ", and so does one more".into(),
        more => format!(", and so do {more} more"),
    };
    let warning = format!(
        "from an address ob starts no program and calls nothing on this computer or in a private network. The source {first}{more}"
    );
    let typed = crate::obi::typed(argument);
    let get = text::shell(&typed);
    Some(Warning::new(warning).hints(vec![format!(
        "ob get {get} saves a file of yours. For a file, and for JSON from a pipe, ob does start such programs and make such calls"
    )]))
}
/// The kinds of the sources `keys` names, or, given none, of every source.
pub(crate) fn kinds_of(document: openbindings::JsonRef<'_>, keys: &[&str]) -> Vec<String> {
    let mut kinds: Vec<String> = document
        .get("sources")
        .and_then(|sources| sources.members())
        .into_iter()
        .flatten()
        .filter(|source| {
            keys.is_empty()
                || source
                    .name
                    .as_str()
                    .is_some_and(|key| keys.contains(&&*key))
        })
        .filter_map(|source| Some(source.value.get("kind")?.as_str()?.into_owned()))
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}
fn installed(
    need: Need,
    wanted: Option<&[String]>,
    warnings: &Warnings,
) -> Result<kinds::Registry, Problem> {
    install::runtime()?.block_on(asked(need, wanted, warnings))
}
/// A delegate that cannot be asked is skipped with a warning naming it and
/// why, whichever command asked (ob provider --help states the rule).
async fn asked(
    need: Need,
    wanted: Option<&[String]>,
    warnings: &Warnings,
) -> Result<kinds::Registry, Problem> {
    let (registry, found) = install::resolve::installed(builtins(), need, wanted).await?;
    for warning in found {
        warnings.warn(warning);
    }
    Ok(registry)
}
