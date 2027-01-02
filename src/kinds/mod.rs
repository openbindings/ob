//! Kind providers for `ob source`, `ob binding`, and `ob invoke`.
//!
//! Build a registry with [registry_with_openapi]. [Registry::iter] lists one
//! row per provider and exact kind, in registration order. [Registry::get]
//! selects the descriptor and source checker of the winning pull provider,
//! or the winning invoke provider if nobody pulls. [Registry::for_invoke]
//! selects the invoke job independently. Higher preference wins within a
//! job, then built in at a tie, then registration order. Built-in
//! preference is zero.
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
//! kind's explanation of an ended call ([Provider::explain]) or a source finding
//! ([Provider::explain_finding]), and a reader for descriptions the kind recognises.

mod declared;
mod description;
pub use description::*;
mod diagnosed;
mod exchange;
mod finding;
pub use finding::*;
mod input;
mod invoke;
mod jsonata;
mod literal;
mod mcp;
mod openapi_r3;
mod provider;
mod reach;
mod usage_r1;

pub use reach::{
    Address, CallData, Destination, Given, Held, LeadsTo, Reach, Recalled, Sent, Server, Template,
    Variable, located, started, unread_choice,
};

pub use diagnosed::{
    CONTENT_SHOWN, Content, Diagnosed, FIELD_SHOWN, Form, Shown, credential_parts,
    forms as mask_forms,
};

pub use exchange::{
    Bound, CONNECT_FAILED, Carried, CredentialMask, Dispatches, Exchange, Hop, MaskedRequest,
    NoStart, ProgramTrouble, RefusedRedirect, Response, Unanswered, dispatch_only_opens,
    dispatch_started, field_display, may_ask, observe_attempt, observe_call, program_starting,
    server_starting, tell_first, unconnected,
};
pub use exchange::{InFlight, RedirectConsent};
pub use exchange::{dispatch_status, finish_dispatch_on_deadline};
pub use input::{InputMismatch, Takes};
pub use jsonata::register as register_jsonata;
pub use literal::register as register_literal;
pub use mcp::{
    Sends as McpSends, Servers as McpServers, reachable as mcp_reachable, register as register_mcp,
    run_of as mcp_run_of, server_name as mcp_server_name,
};
pub use openapi_r3::invocation_problem_message as openapi_invocation_problem_message;
pub use openapi_r3::keys::protect_prepared;
pub use openapi_r3::operation_lookup as openapi_operation_lookup;
pub use openapi_r3::reference_notice as openapi_reference_notice;
pub use openapi_r3::runtime_media_repair as openapi_runtime_media_repair;
pub use openapi_r3::sending_notice as openapi_sending_notice;
pub use openapi_r3::{EDITIONS as OPENAPI_EDITIONS, edition_names};
pub use openapi_r3::{credential_path as openapi_credential_path, options as openapi_options};
pub use openapi_r3::{repeat_hint as openapi_repeat_hint, safe_method as safe_openapi_method};
/// The name of the kind whose binding data is the answer. The kind defines it, and ob writes it
/// nowhere else.
pub use openbindings_json_literal::KIND as LITERAL_KIND;
pub use openbindings_jsonata_binding::KIND as JSONATA_KIND;
/// The name under which ob has MCP servers. The kind defines it, and ob writes it nowhere else.
pub use openbindings_mcp::KIND as MCP_KIND;
pub use provider::{
    AnotherValue, BindingCheck, BindingExplanation, BindingProblem, BindingRemedy, CallEnd,
    CallHints, Carrier, Ending, Explained, Explanation, InvocationBindingCheck, KindFailure,
    LeftTask, ProtectedChoice, Provider, ProviderError, Rejected, RunsFor, RunsPrograms,
    ShownChoice, Uncallable, Unchecked, Unused, explanation, invocation_error, kind_code,
    kind_remedy,
};
pub use provider::{InputCheck, InputProblem};

pub use usage_r1::{Added, Outlined, Planned, Programs, register as register_usage};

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
    next_step: Option<&'static str>,
}

impl Cause {
    pub fn new(message: impl Into<String>, code: Option<String>) -> Self {
        Self {
            message: message.into(),
            code,
            details: Vec::new(),
            next_step: None,
        }
    }

    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }

    pub fn with_next_step(mut self, next_step: &'static str) -> Self {
        self.next_step = Some(next_step);
        self
    }

    pub fn next_step(&self) -> Option<&'static str> {
        self.next_step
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

/// The CLI's built-ins, the OpenAPI kinds, with its host policy for the
/// adapter and `transport` carrying their requests.
pub fn registry_with_openapi<T: openbindings_openapi::Transport + 'static>(
    transport: T,
) -> Registry {
    let mut registry = Registry::default();
    openapi_r3::register(&mut registry, transport);
    registry
}

impl Registry {
    /// Built-in readers, visiting a reader shared by several editions only once.
    pub fn description_readers(
        &self,
        named: Option<&str>,
    ) -> Vec<std::rc::Rc<dyn DescriptionReader>> {
        let mut readers = Vec::new();
        for p in self
            .iter()
            .filter(|p| named.is_none_or(|kind| p.kind() == kind))
        {
            if let Some(reader) = p.description_reader()
                && !readers.iter().any(|r| std::rc::Rc::ptr_eq(r, reader))
            {
                readers.push(reader.clone());
            }
        }
        readers
    }

    pub fn recognise(&self, text: DescriptionText<'_>) -> Option<Recognised> {
        self.description_readers(None)
            .iter()
            .find_map(|r| r.recognise(text))
    }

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

    /// Why no stream of frames goes through `binding`, in words after its kind's name. None
    /// where ob's built-in support for that kind says that it carries one, and where ob has
    /// no such support.
    pub fn carries_no_frames(&self, binding: &openbindings::Binding) -> Option<&'static str> {
        let source = binding.source();
        let kind = source.kind();
        let provider = self.for_invoke(&kind)?;
        if provider.origin() != "built-in" || provider.carries_frames() {
            return None;
        }
        Some(if provider.one_input_per_call(binding) {
            "takes one input value per call"
        } else if provider.has_fixed_answer(binding) {
            "takes no input and gives one fixed answer"
        } else {
            "carries no such stream"
        })
    }

    fn answered(&self, p: &Provider) -> bool {
        !self.unasked.iter().any(|(id, _)| id == p.origin())
    }
}
