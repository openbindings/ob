mod roles;
use crate::kinds::{Provider, Registry};
pub(super) use roles::STARTS_KIND;
pub(super) fn registry() -> Registry {
    let mut registry = Registry::default();
    for provider in roles::providers() {
        registry.register(provider);
    }
    registry
}
