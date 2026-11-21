//! Kind providers for `ob source`, `ob binding`, and `ob invoke`.
//!
//! Build a registry with [registry]. [Registry::iter] lists one row per
//! provider and exact kind, in registration order. [Registry::get] selects
//! the descriptor and source checker of the winning pull provider, or the
//! winning invoke provider if nobody pulls. [Registry::for_invoke] selects
//! the invoke job independently. Higher preference wins within a job, then
//! built in at a tie, then registration order. Built-in preference is zero.
//!
//! [Provider::origin] returns `"built-in"` or the delegate's registration ID.
//! The role accessors return the SDK roles themselves. Import
//! `KindDescriptorExt` and `SourceCheckerExt` for `descriptor().describe_kind`
//! and `.check_source`, `SourcePullerExt` for `puller()?.pull_source`, and
//! `BindingInvokerExt` for `invoker()?.invoke`. All take SDK requests,
//! context, cancellation and results. Read support claims and the relevant
//! execution disclosure before calling. The caller owns permission, context
//! collection, edits and output validation.
//!
//! Installation code can append a delegate's advertised providers with
//! [Registry::register], or record a failed advertisement with
//! [Registry::unavailable]. Pass an SDK descriptor to [Provider::new], then
//! attach just the roles implemented for that kind with [Provider::with_checker],
//! [Provider::with_puller] and [Provider::with_invoker]. The two jobs carry
//! their effective preferences. Hooks use `io::Error` for operational failures
//! and the SDK types for rejections, cancellation and context challenges.
//! `Rc` lets provider configuration and a native HTTP client live across
//! checked calls on the CLI's current-thread runtime.

mod input;
mod invoke;
mod openapi;
mod provider;

pub use input::{InputMismatch, Takes};
pub use provider::{BindingProblem, Provider, ProviderError};

#[derive(Clone, Default)]
pub struct Registry {
    providers: Vec<Provider>,
    unasked: Vec<String>,
}

pub fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register(openapi::provider());
    registry
}

impl Registry {
    pub fn register(&mut self, provider: Provider) {
        self.providers.push(provider);
    }

    pub fn unavailable(&mut self, delegate: String) {
        if !self.unasked.contains(&delegate) {
            self.unasked.push(delegate);
        }
    }

    pub fn unasked(&self) -> &[String] {
        &self.unasked
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Provider> {
        self.providers.iter()
    }

    pub fn get(&self, kind: &str) -> Option<&Provider> {
        self.select(kind, Provider::pull_preference)
            .or_else(|| self.for_invoke(kind))
            .or_else(|| self.iter().find(|p| p.kind() == kind && self.answered(p)))
    }

    pub fn for_invoke(&self, kind: &str) -> Option<&Provider> {
        self.select(kind, Provider::invoke_preference)
    }

    fn select(
        &self,
        kind: &str,
        preference: fn(&Provider) -> Option<&openbindings_internal_json::decimal::Decimal>,
    ) -> Option<&Provider> {
        self.providers
            .iter()
            .rev()
            .filter(|p| p.kind() == kind && self.answered(p))
            .filter_map(|p| Some(((preference(p)?, p.origin() == "built-in"), p)))
            .max_by(|(a, _), (b, _)| a.0.compare(b.0).then(a.1.cmp(&b.1)))
            .map(|(_, p)| p)
    }

    fn answered(&self, p: &Provider) -> bool {
        !self.unasked.iter().any(|id| id == p.origin())
    }
}
