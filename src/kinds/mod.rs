//! Stand-in for the built-in kinds seat. The release inventory is empty.
use crate::install::bridge::Delegate;
pub(crate) use crate::install::providers::{Provider, Registry};
use std::rc::Rc;

#[cfg(not(test))]
pub(crate) type Roles = Delegate;
#[cfg(test)]
#[path = "../../tests/support/install_roles.rs"]
mod roles;
#[cfg(test)]
pub(crate) use roles::Roles;

pub(crate) fn delegate_roles(adapter: Delegate) -> Rc<Roles> {
    #[cfg(test)]
    let adapter = Roles::Delegate(adapter);
    Rc::new(adapter)
}
pub(crate) fn builtins() -> Registry {
    Registry::default()
}

/// Integration entry point for kind/source/service commands. A corrupt store
/// is an operational error. No caller should silently claim a complete listing.
#[allow(dead_code)] // callers of the full registry belong to the other seats
pub(crate) fn registry() -> Result<Registry, crate::obi::Problem> {
    crate::install::runtime()?.block_on(registry_async())
}

#[allow(dead_code)]
pub(crate) async fn registry_async() -> Result<Registry, crate::obi::Problem> {
    let (registry, warnings) = crate::install::resolve::installed(builtins()).await?;
    use std::io::Write;
    for warning in warnings {
        let _ = writeln!(std::io::stderr(), "warning: {warning}");
    }
    Ok(registry)
}
