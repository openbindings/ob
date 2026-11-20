mod roles;
use roles::Roles;
pub(crate) struct Registry(Vec<Provider>);
pub(crate) struct Provider {
    kind: &'static str,
    origin: &'static str,
    roles: Roles,
    pulls: bool,
}

pub(crate) fn registry() -> Registry {
    Registry(roles::providers())
}
impl Registry {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.0.iter()
    }
    pub(crate) fn get(&self, kind: &str) -> Option<&Provider> {
        self.iter().find(|p| p.kind() == kind)
    }
}
impl Provider {
    pub(crate) fn kind(&self) -> &str {
        self.kind
    }
    pub(crate) fn origin(&self) -> &str {
        self.origin
    }
    pub(crate) fn descriptor(&self) -> &Roles {
        &self.roles
    }
    pub(crate) fn puller(&self) -> Option<&Roles> {
        self.pulls.then_some(&self.roles)
    }
    pub(crate) fn invoker(&self) -> Option<&Roles> {
        self.kind.starts_with("example.").then_some(&self.roles)
    }
}
