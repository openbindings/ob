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
pub use provider::{
    BindingCheck, BindingProblem, Carrier, KindFailure, Provider, ProviderError, Unchecked,
    invocation_error, kind_code,
};

#[derive(Clone, Default)]
pub struct Registry {
    providers: Vec<Provider>,
    /// Each delegate that could not be asked, and why.
    unasked: Vec<(String, String)>,
}

pub fn registry() -> Registry {
    let mut registry = Registry::default();
    // One HTTP request and its response: a call rejects a second input and
    // emits at most one output (docs/kinds/example.openapi@1.md, sections 2
    // and 4).
    registry.register(openapi::provider().marked_one_value());
    registry
}

/// Whether `code`, from a failure of `kind`, is the built-in kind's for a
/// connection that could not be made, so nothing was sent
/// (docs/kinds/example.openapi@1.md). A kind's code means what that kind
/// defines, so it is read with the kind.
pub fn unreachable(kind: &str, code: &str) -> bool {
    openapi::unreachable(kind, code)
}

impl Registry {
    pub fn register(&mut self, provider: Provider) {
        self.providers.push(provider);
    }

    /// Record that `delegate` could not be asked, and why, in ob's words.
    pub fn unavailable(&mut self, delegate: String, cause: String) {
        if !self.unasked.iter().any(|(id, _)| *id == delegate) {
            self.unasked.push((delegate, cause));
        }
    }

    /// The delegates that could not be asked, by registration ID.
    pub fn unasked(&self) -> Vec<&str> {
        self.unasked.iter().map(|(id, _)| id.as_str()).collect()
    }

    /// Why each of [Registry::unasked] could not be asked, in its order.
    pub fn causes(&self) -> Vec<&str> {
        self.unasked.iter().map(|(_, why)| why.as_str()).collect()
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

    /// Whether ob's built-in support for `kind` carries one value each way
    /// per call. False for a kind ob cannot judge, such as a delegate's.
    pub fn carries_one_value(&self, kind: &str) -> bool {
        self.iter()
            .any(|p| p.kind() == kind && p.origin() == "built-in" && p.one_value_per_call())
    }

    /// A supported kind close to `kind`, which nothing supports, for a
    /// did-you-mean: the same kind in another case or at another version,
    /// its name without the namespace or version (`openapi` for
    /// `example.openapi@1`), or a near spelling. Kinds are still compared
    /// whole: a suggestion is never used in place of the kind given.
    pub fn suggest(&self, kind: &str) -> Option<&str> {
        let typed = kind.to_ascii_lowercase();
        let unversioned = |k: &str| k.rsplit_once('@').map_or(k, |(name, _)| name).to_owned();
        let close = |k: &str| {
            let k = k.to_ascii_lowercase();
            let name = unversioned(&k);
            let short = name.rsplit_once('.').map_or(name.as_str(), |(_, s)| s);
            let short_versioned = k.rsplit_once('.').map_or(k.as_str(), |(_, s)| s);
            typed == k
                || unversioned(&typed) == name
                || typed == short
                || typed == short_versioned
                || (typed.len() <= 128 && k.len() <= 128 && strsim::levenshtein(&typed, &k) <= 2)
        };
        self.iter()
            .filter(|p| self.answered(p))
            .map(Provider::kind)
            .find(|k| *k != kind && close(k))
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
        !self.unasked.iter().any(|(id, _)| id == p.origin())
    }
}
