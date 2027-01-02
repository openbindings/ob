//! Standalone JSONata for OpenBindings. A binding holds one expression.
//! Each call evaluates once on clean closure with at most one root.
//!
//! The evaluation runs inside the poll of the invocation and cannot be interrupted. A host that
//! wants to cancel or to keep a time limit polls the invocation where that blocks nothing else.
#![forbid(unsafe_code)]

use openbindings::JsonValue;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    INVOKE_BINDING, InvocationError, InvocationLimits, ProviderIo,
};
use openbindings_jsonata::{Error, check_standalone, evaluate_standalone};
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

/// The kind's name, and the names that begin with it. **The one place where it is written.** It is a
/// private name, by the habit of `ob`. No public one has been chosen.
macro_rules! named {
    ($($rest:literal)?) => {
        concat!("local.jsonata.r2" $(, ".", $rest)?)
    };
}

pub const KIND: &str = named!();
/// A checked source has data (JN-02).
const SOURCE_DATA: &str = named!("source-data");

const SUMMARY: &str = "A JSONata expression, written in the binding, makes the answer.";
const SUPPORTS: [&str; 2] = [INVOKE_BINDING, CHECK_SOURCE];

/// What the author of the expression wrote for the caller with `$error` or `$assert` (JN-17). It can
/// contain input values, so nothing here prints it, not even `Debug`. Only the caller gets it.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorMessage(String);
impl AuthorMessage {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}
impl fmt::Debug for AuthorMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthorMessage(not shown)")
    }
}

/// Why there is no answer. The SDK supplies a binding and source only once both have been
/// obtained, so `None` from `data()` here always means absent, never unknown.
///
/// It holds no part of the expression or its values, so a host can log it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoSuchBinding,
    OtherKind,
    /// JN-02
    SourceData,
    /// JN-01
    NoText,
    /// JN-03
    NoExpression,
    /// JN-09
    SecondValue,
    /// JN-16, with the author's message if there is one
    Failed(Option<AuthorMessage>),
    /// The expression raised an error but its whole text could not be conveyed.
    MessageOmitted,
    /// JN-18, with what the evaluator says of its limit
    Implementation(String),
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSuchBinding => "the interface has no such binding",
            Self::OtherKind => "this implementation does not know the kind",
            Self::SourceData => {
                "a source of this kind has no data. Put the expression in the binding's data"
            }
            Self::NoText => "the binding's data is not a string with an expression",
            Self::NoExpression => "the binding's data is not a JSONata expression",
            Self::SecondValue => "the expression has one root and received two values",
            Self::MessageOmitted => {
                "the expression failed and its complete message could not be returned"
            }
            Self::Failed(None) => "the expression failed",
            Self::Failed(Some(_)) => {
                "the expression failed with a message of its author, which only the caller gets"
            }
            Self::Implementation(why) => {
                return write!(f, "this implementation cannot evaluate it: {why}");
            }
        })
    }
}
impl std::error::Error for Refusal {}

/// Tells the host that a call succeeded without an output because the result was undefined
/// (JN-11). The caller sees only the success. A person may want to know, since a missing pair of
/// quotation marks looks the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoundNothing;
impl fmt::Display for FoundNothing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the expression found nothing and produced no output")
    }
}
impl std::error::Error for FoundNothing {}

/// What the evaluator's error means here. This is the only place that knows its cases.
///
/// It tells apart what the expression did, what its author said, and what it cannot do itself.
fn refusal(error: Error) -> Refusal {
    match error {
        Error::Syntax => Refusal::NoExpression,
        Error::Failed => Refusal::Failed(None),
        // Without a text the author wrote none, and one that was cut is not theirs (JN-17).
        Error::Raised(text) => match text {
            Some(message) if !message.is_whole() => Refusal::MessageOmitted,
            Some(message) if !message.expose().is_empty() => {
                Refusal::Failed(Some(AuthorMessage::new(message.expose())))
            }
            _ => Refusal::Failed(None),
        },
        // Also what a later evaluator adds: nothing here may blame an expression unread.
        other => Refusal::Implementation(other.to_string()),
    }
}

/// What the caller learns: section 7 of the mapping (D).
impl From<Refusal> for InvocationError {
    fn from(refusal: Refusal) -> Self {
        let reason = match refusal {
            Refusal::NoSuchBinding => return Self::binding_not_found(),
            // The words of this kind say nothing about a binding of another one.
            Refusal::OtherKind => return Self::refused(),
            Refusal::SourceData => r#"{"reason":"source-data"}"#,
            Refusal::NoText | Refusal::NoExpression => r#"{"reason":"binding-data"}"#,
            Refusal::SecondValue => r#"{"reason":"input-value"}"#,
            Refusal::MessageOmitted => return omitted(),
            Refusal::Failed(message) => return failed(message.as_ref()),
            Refusal::Implementation(_) => r#"{"reason":"implementation"}"#,
        };
        refused(reason)
    }
}
fn refused(data: &str) -> InvocationError {
    let data = JsonValue::parse(data).expect("written here as JSON");
    InvocationError::new("ERR_REFUSED", Some(data)).expect("a nonempty code")
}
fn omitted() -> InvocationError {
    refused(r#"{"reason":"failed","messageOmitted":true}"#)
}
/// Retain the author's complete message if the default SDK carrier can hold it.
/// A host may impose a smaller limit on the whole error.
fn failed(message: Option<&AuthorMessage>) -> InvocationError {
    if let Some(AuthorMessage(text)) = message {
        if text.is_empty() {
            return refused(r#"{"reason":"failed"}"#);
        }
        if text.len() > InvocationLimits::default().max_error_bytes {
            return omitted();
        }
        let text = serde_json::to_string(text).expect("a string is JSON");
        let error = refused(&format!(r#"{{"reason":"failed","error":{text}}}"#));
        if error
            .to_json()
            .is_ok_and(|v| v.encoded_len() <= InvocationLimits::default().max_error_bytes)
        {
            return error;
        }
        return omitted();
    }
    refused(r#"{"reason":"failed"}"#)
}

/// Evaluates expressions. It holds no state and needs no configuration.
#[derive(Clone, Copy, Debug, Default)]
pub struct Jsonata;

/// The binding's expression, as far as it can be judged without evaluating it.
///
/// # Errors
/// Returns the same refusal as preflight for an invalid or unreadable binding.
pub fn expression(request: &BindingRequest) -> Result<String, Refusal> {
    prepared(request).map(|expression| expression.text)
}

fn prepared(request: &BindingRequest) -> Result<Expression, Refusal> {
    let binding = request
        .interface
        .binding(&request.binding)
        .ok_or(Refusal::NoSuchBinding)?;
    let source = binding.source();
    Jsonata::prepare(&source.kind(), source.data().is_some(), binding.data())
}

impl Jsonata {
    /// Check the effective record of a resolved binding without evaluating it.
    /// Any source data, including null, is present. Only absence gives `None`.
    ///
    /// # Errors
    /// Returns the same refusal as preflight for an invalid or unreadable binding.
    pub fn prepare(
        kind: &str,
        has_source_data: bool,
        data: Option<JsonValue>,
    ) -> Result<Expression, Refusal> {
        if kind != KIND {
            return Err(Refusal::OtherKind);
        }
        if has_source_data {
            return Err(Refusal::SourceData);
        }
        let data = data.ok_or(Refusal::NoText)?;
        let text = data.view().as_str().ok_or(Refusal::NoText)?;
        check_standalone(&text).map_err(|error| match error {
            // Nothing was evaluated yet, so the expression cannot have failed.
            Error::Failed | Error::Raised(_) => {
                Refusal::Implementation("the evaluator could not check it".into())
            }
            other => refusal(other),
        })?;
        Ok(Expression {
            text: text.into_owned(),
            root: Ok(None),
        })
    }
}

/// One invocation. Drop it on cancellation or input failure. Only clean
/// completion of input permits a call to [Expression::finish].
pub struct Expression {
    text: String,
    root: Result<Option<JsonValue>, Refusal>,
}

impl Expression {
    /// Deliver one root. An array is one value, and null differs from absence.
    ///
    /// # Errors
    /// A second delivery ends the call immediately, even for a constant.
    pub fn push(&mut self, value: JsonValue) -> Result<(), Refusal> {
        if !matches!(self.root, Ok(None)) {
            self.root = Err(Refusal::SecondValue);
            return Err(Refusal::SecondValue);
        }
        self.root = Ok(Some(value));
        Ok(())
    }

    /// Evaluate once on clean closure. Undefined succeeds without an output.
    ///
    /// # Errors
    /// A prior refusal prevents evaluation. The evaluator may fail, raise an
    /// authored message or report a limit.
    pub fn finish(self) -> Result<Option<JsonValue>, Refusal> {
        let root = self.root?;
        evaluate_standalone(&self.text, root.as_ref()).map_err(refusal)
    }
}

async fn answer(
    request: BindingRequest,
    io: &mut ProviderIo,
    cancelled: &CancellationToken,
) -> Result<Option<JsonValue>, Refusal> {
    let mut call = prepared(&request)?;
    while let Some(value) = io.next().await {
        call.push(value)?;
    }
    if cancelled.is_cancelled() {
        // Nobody hears this answer: the invocation has ended as cancelled.
        return Ok(None);
    }
    call.finish()
}

impl BindingInvoker for Jsonata {
    // `Send` is offered to hosts that want it. Nothing here asks a host for it.
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + Send + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        mut io: ProviderIo,
        cancelled: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            match answer(request, &mut io, &cancelled).await {
                Ok(Some(value)) => io.send(value).await,
                // Undefined is success without an output: section 5 of the mapping (B).
                Ok(None) => {
                    if !cancelled.is_cancelled() {
                        io.report_diagnostic(Arc::new(FoundNothing));
                    }
                    Ok(())
                }
                Err(refusal) => {
                    io.report_diagnostic(Arc::new(refusal.clone()));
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
        ready(prepared(&request).map(|_| None).map_err(Into::into))
    }
}

impl CanActOnKind for Jsonata {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == KIND
    }
}

impl KindDescriptor for Jsonata {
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
        // An expression reaches nothing but its input, so the call starts nothing.
        let invoke = InvokeDescription::new(
            "Evaluates the binding's JSONata expression over the input value. Contacts nothing.",
            false,
        )
        .expect("constant disclosure");
        let check = CheckDescription::new("Checks that the source has no data.", false)
            .expect("constant disclosure");
        // No schema for source data: a source of this kind has none. The interface cannot say
        // that binding data must be present, so the description does.
        let data = JsonValue::parse(
            r#"{"title":"Expression","description":"Required. One JSONata 2.2.2 expression. It sees the input value as $. Everyone who can read the binding can read it.","type":"string"}"#,
        )
        .expect("constant schema");
        let description = KindDescription::builder(KIND, SUMMARY)
            .supports(SUPPORTS)
            .invoke(invoke)
            .check(check)
            .binding_data(data)
            .build()
            .expect("constant description");
        ready(Ok(description))
    }
}

impl SourceChecker for Jsonata {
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
            let (code, message) = (SOURCE_DATA, Refusal::SourceData.to_string());
            CheckResult::Rejected(
                CheckRejection::new(code, message, None).expect("constant rejection"),
            )
        }))
    }
}
