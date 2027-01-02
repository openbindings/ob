//! JSON Literal, a kind whose binding data is the answer: each call returns that JSON value
//! once and ends. A source of the kind has no data, and what a caller sends is ignored.
//!
//! Limit of the SDK's invocation request, not of the kind: `BindingRequest` holds a
//! `ConformantDocument`, which exists only once conformance is established. One entry
//! that could not be obtained therefore withholds every answer in the document.
#![forbid(unsafe_code)]

use openbindings::JsonValue;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    INVOKE_BINDING, InvocationError, ProviderIo,
};
use openbindings_kind_description::{
    CHECK_SOURCE, CheckDescription, CheckFailure, CheckRejection, CheckResult, CheckSourceRequest,
    DescribeKindRequest, InvokeDescription, KindDescription, KindDescriptor, KindSummary,
    SourceChecker, SourceEntry,
};
use std::{
    fmt,
    future::{Future, Ready, ready},
    pin::Pin,
    sync::Arc,
};

/// The kind's name, and what the kind defines under it. **The one place where it is written.** It
/// is a private name. No public one has been chosen.
macro_rules! named {
    ($($rest:literal)?) => {
        concat!("local.json-literal.r1" $(, ".", $rest)?)
    };
}
/// The private kind string.
pub const KIND: &str = named!();

const SUMMARY: &str = "One JSON value, written in the binding, is the answer.";
const SUPPORTS: [&str; 2] = [INVOKE_BINDING, CHECK_SOURCE];

/// Why there is no answer to return. The SDK supplies a binding and source only once
/// both have been obtained, so `None` from `data()` here always means absent, never unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoSuchBinding,
    OtherKind,
    /// The source has data, and `null` is data too.
    SourceData,
    /// The binding has no data.
    NoAnswer,
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSuchBinding => "the interface has no such binding",
            Self::OtherKind => "this implementation does not know the kind",
            Self::SourceData => {
                "a source of this kind has no data; the answer belongs in the binding's data"
            }
            Self::NoAnswer => {
                "the binding has no data, so it states no answer; use null to answer null"
            }
        })
    }
}
impl std::error::Error for Refusal {}
impl From<Refusal> for InvocationError {
    fn from(refusal: Refusal) -> Self {
        let reason = match refusal {
            Refusal::NoSuchBinding => return Self::binding_not_found(),
            // The words of this kind say nothing about a binding of another one.
            Refusal::OtherKind => return Self::refused(),
            Refusal::SourceData => r#"{"reason":"source-data"}"#,
            Refusal::NoAnswer => r#"{"reason":"binding-data"}"#,
        };
        let data = JsonValue::parse(reason).expect("constant JSON");
        Self::new("ERR_REFUSED", Some(data)).expect("a nonempty code")
    }
}

/// Returns fixed answers. It holds no state and needs no configuration.
#[derive(Clone, Copy, Debug, Default)]
pub struct Literal;

fn answer(request: &BindingRequest) -> Result<JsonValue, Refusal> {
    let binding = request
        .interface
        .binding(&request.binding)
        .ok_or(Refusal::NoSuchBinding)?;
    let source = binding.source();
    Literal::answer(&source.kind(), source.data().is_some(), binding.data())
}

impl Literal {
    /// Use the effective record of an already resolved binding. Pass `true` for
    /// any source data, including null. Only an absent binding member is `None`.
    ///
    /// # Errors
    /// Refuses a different kind, source data or a missing answer, in that order.
    pub fn answer(
        kind: &str,
        has_source_data: bool,
        data: Option<JsonValue>,
    ) -> Result<JsonValue, Refusal> {
        if kind != KIND {
            return Err(Refusal::OtherKind);
        }
        if has_source_data {
            return Err(Refusal::SourceData);
        }
        data.ok_or(Refusal::NoAnswer)
    }
}

impl BindingInvoker for Literal {
    // `Send` is offered to hosts that want it. Nothing here asks a host for it.
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + Send + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    /// Never reads input. The SDK has room for the first output when the call starts,
    /// so the call ends in the same step, and the SDK discards what the caller supplied.
    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            match answer(&request) {
                Ok(value) => io.send(value).await,
                Err(refusal) => {
                    io.report_diagnostic(Arc::new(refusal));
                    Err(refusal.into())
                }
            }
        })
    }

    fn handle_preflight<'a>(
        &'a self,
        request: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        ready(answer(&request).map(|_| None).map_err(Into::into))
    }
}

impl CanActOnKind for Literal {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == KIND
    }
}

impl KindDescriptor for Literal {
    type Error = Refusal;
    type List<'a> = Ready<Result<Vec<KindSummary>, Refusal>>;
    type Describe<'a> = Ready<Result<KindDescription, Refusal>>;

    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        let summary = KindSummary::builder(KIND)
            .description(SUMMARY)
            .supports(SUPPORTS)
            .build()
            .expect("constant summary");
        ready(Ok(vec![summary]))
    }

    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        if request.kind() != KIND {
            return ready(Err(Refusal::OtherKind));
        }
        let invoke = InvokeDescription::new("Returns the binding's data. Contacts nothing.", false)
            .expect("constant disclosure");
        let check = CheckDescription::new("Checks that the source has no data.", false)
            .expect("constant disclosure");
        // No schema for source data: a source of this kind has none. The interface cannot say
        // that binding data must be present, so the description does.
        let answer = JsonValue::parse(
            r#"{"title":"Answer","description":"Required. One JSON value, and every successful call returns that value. Its spelling may differ, as 1.5 for 1.50. An array is one value, and null answers null. Everyone who can read the binding can read it."}"#,
        )
        .expect("constant schema");
        let description = KindDescription::builder(KIND, SUMMARY)
            .supports(SUPPORTS)
            .invoke(invoke)
            .check(check)
            .binding_data(answer)
            .build()
            .expect("constant description");
        ready(Ok(description))
    }
}

impl SourceChecker for Literal {
    type Error = Refusal;
    type Check<'a> = Ready<Result<CheckResult, CheckFailure<Refusal>>>;

    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        _: CancellationToken,
    ) -> Self::Check<'_> {
        if request.kind() != KIND {
            return ready(Err(CheckFailure::Operational(Refusal::OtherKind)));
        }
        ready(Ok(if request.data().is_none() {
            CheckResult::Checked(SourceEntry::new(KIND, None).expect("constant entry"))
        } else {
            let (code, message) = (named!("source-data"), Refusal::SourceData.to_string());
            CheckResult::Rejected(
                CheckRejection::new(code, message, None).expect("constant rejection"),
            )
        }))
    }
}
