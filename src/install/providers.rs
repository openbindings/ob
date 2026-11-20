//! Registry storage and per-job selection for the integration stand-in.
use crate::kinds::Roles;
use openbindings_internal_json::decimal::Decimal;
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone)]
struct Job {
    origin: Rc<str>,
    roles: Rc<Roles>,
    preference: Rc<Decimal>,
}
#[derive(Clone)]
pub(crate) struct Provider {
    kind: String,
    origin: Rc<str>,
    descriptor: Rc<Roles>,
    summary: Option<openbindings_kind_description::KindSummary>,
    puller: Option<Job>,
    invoker: Option<Job>,
}
impl Provider {
    pub(crate) fn new(
        kind: String,
        origin: String,
        roles: Rc<Roles>,
        pull: Option<Rc<Decimal>>,
        invoke: Option<Rc<Decimal>>,
    ) -> Self {
        let origin: Rc<str> = origin.into();
        let job = |preference| Job {
            origin: origin.clone(),
            roles: roles.clone(),
            preference,
        };
        Self {
            kind,
            summary: None,
            puller: pull.map(job),
            invoker: invoke.map(job),
            descriptor: roles,
            origin,
        }
    }
    pub(crate) fn advertised(
        mut self,
        summary: openbindings_kind_description::KindSummary,
    ) -> Self {
        self.summary = Some(summary);
        self
    }
    #[allow(dead_code)] // used by the integrating kind list
    pub(crate) fn summary(&self) -> Option<&openbindings_kind_description::KindSummary> {
        self.summary.as_ref()
    }
    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }
    pub(crate) fn descriptor(&self) -> &Roles {
        &self.descriptor
    }
    pub(crate) fn puller(&self) -> Option<&Roles> {
        self.puller.as_ref().map(|p| p.roles.as_ref())
    }
    pub(crate) fn invoker(&self) -> Option<&Roles> {
        self.invoker.as_ref().map(|p| p.roles.as_ref())
    }
    /// The descriptor, pull and invocation for a kind can have different recipients.
    #[allow(dead_code)] // used by the integrating source and service commands
    pub(crate) fn pull_origin(&self) -> Option<&str> {
        self.puller.as_ref().map(|job| job.origin.as_ref())
    }
    pub(crate) fn invoke_origin(&self) -> Option<&str> {
        self.invoker.as_ref().map(|job| job.origin.as_ref())
    }
    fn combine(&mut self, candidate: &Self) {
        let better = |old: &Option<Job>, new: &Option<Job>| {
            new.as_ref().is_some_and(|n| {
                old.as_ref()
                    .is_none_or(|o| n.preference.compare(&o.preference).is_gt())
            })
        };
        let pull = better(&self.puller, &candidate.puller);
        let invoke = better(&self.invoker, &candidate.invoker);
        if pull || (self.puller.is_none() && invoke) {
            self.descriptor = candidate.descriptor.clone();
            self.origin.clone_from(&candidate.origin);
            self.summary.clone_from(&candidate.summary);
        }
        if pull {
            self.puller.clone_from(&candidate.puller);
        }
        if invoke {
            self.invoker.clone_from(&candidate.invoker);
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Registry {
    pub(crate) unasked: Vec<String>,
    providers: Vec<Provider>,
    selected: BTreeMap<String, Provider>,
}
impl Registry {
    pub(crate) fn get(&self, kind: &str) -> Option<&Provider> {
        self.selected.get(kind)
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.providers.iter()
    }
    pub(crate) fn add(&mut self, provider: Provider) {
        if provider.origin() == "built-in"
            || provider.puller.is_some()
            || provider.invoker.is_some()
        {
            self.selected
                .entry(provider.kind.clone())
                .and_modify(|old| old.combine(&provider))
                .or_insert_with(|| provider.clone());
        }
        self.providers.push(provider);
    }
}
