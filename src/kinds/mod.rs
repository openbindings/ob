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
//!
//! Built-in support may also attach hooks no interface carries, each
//! optional: a rule for binding data beyond its schema
//! ([Provider::check_binding]), what a binding's target takes as input, the
//! kind's reason for a refusal ([Provider::refusal_reason]), and its record
//! of the last call's requests ([Provider::exchange]). Without one, ob
//! behaves as it does for a kind that says nothing more.

mod diagnosed;
mod exchange;
mod input;
mod invoke;
mod openapi;
mod openapi_r3;
mod provider;

pub use diagnosed::{CONTENT_SHOWN, Content, Diagnosed, Shown, credential_parts};
pub use exchange::{Bound, CONNECT_FAILED, Carried, Exchange, Hop, Response};
pub use input::{InputMismatch, Takes};
pub use openapi_r3::options as openapi_options;
pub use provider::{
    BindingCheck, BindingProblem, Carrier, Explained, Explanation, KindFailure, KindRefusal,
    Provider, ProviderError, Uncallable, Unchecked, explanation, invocation_error, kind_code,
};

/// The built-in kind whose sources stand for OpenAPI descriptions.
pub const OPENAPI: &str = openapi::KIND;

#[derive(Clone, Default)]
pub struct Registry {
    providers: Vec<Provider>,
    /// Each delegate that could not be asked, and why.
    unasked: Vec<(String, Cause)>,
}

/// What a provider of a kind is chosen for: one of the two jobs, each ranked
/// by its own preference, or describing a kind that none of them does a job
/// for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Pull,
    Invoke,
    Describe,
}

impl Role {
    /// Every role, in the order a kind's descriptor is chosen by: the one ob
    /// would pull the kind with, or, where nothing pulls it, invoke it with
    /// (choice 56).
    pub const ALL: [Self; 3] = [Self::Pull, Self::Invoke, Self::Describe];

    /// The job, as a message names it, and the operation of the interfaces a
    /// provider does it by; none for describing a kind.
    pub fn job(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Pull => Some(("pull", openbindings_source_pull::PULL_SOURCE)),
            Self::Invoke => Some(("invoke", openbindings_invocation::INVOKE_BINDING)),
            Self::Describe => None,
        }
    }

    /// Whether the kind's description, which decides it, says its provider
    /// supports the kind for this role.
    pub fn described(self, description: &openbindings_kind_description::KindDescription) -> bool {
        match self {
            Self::Pull => description.pull().is_some(),
            Self::Invoke => description.invoke().is_some(),
            Self::Describe => true,
        }
    }
}

/// Why a delegate could not be asked: ob's sentence, any words it relays
/// included, controls escaped, and the code of the call that failed, where
/// one did. A line prints the code after the sentence.
#[derive(Clone, Debug)]
pub struct Cause {
    message: String,
    code: Option<String>,
    /// The lines below the sentence, such as each problem of an answer
    /// that fails its operation's output schema.
    details: Vec<String>,
}

impl Cause {
    pub fn new(message: impl Into<String>, code: Option<String>) -> Self {
        Self {
            message: message.into(),
            code,
            details: Vec::new(),
        }
    }

    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }

    pub fn details(&self) -> &[String] {
        &self.details
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }
}

pub fn registry() -> Registry {
    let mut registry = Registry::default();
    // One HTTP request and its response: a call rejects a second input and
    // emits at most one output (docs/kinds/example.openapi@1.md, sections 2
    // and 4). A response is that output or an error of the kind's own, so a
    // call carries no error of the operation's.
    registry.register(openapi::provider().marked_one_value().marked_own_errors());
    registry
}

/// The CLI's built-ins, with its host policy for the OpenAPI adapter.
pub fn registry_with_openapi<T: openbindings_openapi::Transport + 'static>(
    transport: T,
) -> Registry {
    let mut registry = registry();
    openapi_r3::register(&mut registry, transport);
    registry
}

/// Whether `code`, from a failure of `kind`, is the built-in kind's for a
/// connection that could not be made, so nothing was sent
/// (docs/kinds/example.openapi@1.md). A kind's code means what that kind
/// defines, so it is read with the kind.
pub fn unreachable(kind: &str, code: &str) -> bool {
    openapi::unreachable(kind, code)
}

/// Whether `code`, from a failed call under a kind ob invokes built in, is
/// that kind's for a complete response the operation does not declare: the
/// service was reached and answered, in its own words
/// (docs/kinds/example.openapi@1.md).
pub fn responded(code: &str) -> bool {
    openapi::responded(code)
}

impl Registry {
    pub fn register(&mut self, provider: Provider) {
        self.providers.push(provider);
    }

    /// Record that `delegate` could not be asked, and why.
    pub fn unavailable(&mut self, delegate: String, cause: Cause) {
        if !self.unasked.iter().any(|(id, _)| *id == delegate) {
            self.unasked.push((delegate, cause));
        }
    }

    /// The delegates that could not be asked, by registration ID.
    pub fn unasked(&self) -> Vec<&str> {
        self.unasked.iter().map(|(id, _)| id.as_str()).collect()
    }

    /// Why each of [Registry::unasked] could not be asked, in its order.
    pub fn causes(&self) -> Vec<&Cause> {
        self.unasked.iter().map(|(_, cause)| cause).collect()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Provider> {
        self.providers.iter()
    }

    pub fn get(&self, kind: &str) -> Option<&Provider> {
        Role::ALL
            .into_iter()
            .find_map(|role| self.ranked(kind, role).first().copied())
    }

    pub fn for_invoke(&self, kind: &str) -> Option<&Provider> {
        self.ranked(kind, Role::Invoke).first().copied()
    }

    /// The providers of `kind` that have `role`, as the job's rule ranks
    /// them: the higher preference first, then built-in support, then the
    /// earlier registration.
    pub fn ranked(&self, kind: &str, role: Role) -> Vec<&Provider> {
        let mut ranked: Vec<_> = self
            .providers
            .iter()
            .filter(|p| p.kind() == kind && self.answered(p))
            .filter_map(|p| Some((p.preference(role)?, p.origin() == "built-in", p)))
            .collect();
        // Stable, so registration order decides at the end.
        ranked.sort_by(|(a, a_built_in, _), (b, b_built_in, _)| {
            let preference = match (a, b) {
                (Some(a), Some(b)) => b.compare(a),
                _ => return std::cmp::Ordering::Equal,
            };
            preference.then(b_built_in.cmp(a_built_in))
        });
        ranked.into_iter().map(|(.., p)| p).collect()
    }

    /// Leave `origin` out of what is chosen for `kind`: for one role, or,
    /// given none, for every one.
    pub fn pass_over(&mut self, kind: &str, origin: &str, role: Option<Role>) {
        let named = |p: &Provider| p.kind() == kind && p.origin() == origin;
        match role {
            Some(role) => (self.providers.iter_mut())
                .filter(|p| named(p))
                .for_each(|p| p.drop_role(role)),
            None => self.providers.retain(|p| !named(p)),
        }
    }

    /// Whether ob's built-in support for `kind` carries one value each way
    /// per call. False for a kind ob cannot judge, such as a delegate's.
    pub fn carries_one_value(&self, kind: &str) -> bool {
        self.iter()
            .any(|p| p.kind() == kind && p.origin() == "built-in" && p.one_value_per_call())
    }

    fn answered(&self, p: &Provider) -> bool {
        !self.unasked.iter().any(|(id, _)| id == p.origin())
    }
}
