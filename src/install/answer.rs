//! A terminal answer is available only while polling the matching delegate call.
//! The checked SDK request supplies the exact bytes used again by the bridge.
use super::bridge::{check_payload, pull_payload};
use openbindings::JsonValue;
use openbindings_context::Context;
use openbindings_invocation::{BindingRequest, InvocationError};
use openbindings_kind_description::{CHECK_SOURCE, CheckSourceRequest};
use openbindings_source_pull::{PULL_SOURCE, PullRequest};
use std::{cell::RefCell, future::Future};

tokio::task_local! {static CURRENT: Answer;}
pub(crate) struct Answer {
    recipient: String,
    operation: &'static str,
    request: JsonValue,
    value: RefCell<Option<Context>>,
}
impl Answer {
    fn new(
        id: &str,
        operation: &'static str,
        value: Option<&Context>,
        encode: impl FnOnce() -> Result<JsonValue, InvocationError>,
    ) -> Result<Option<Self>, InvocationError> {
        let Some(value) = value.filter(|_| id != "built-in") else {
            return Ok(None);
        };
        Ok(Some(Self {
            recipient: id.to_owned(),
            operation,
            request: encode()?,
            value: RefCell::new(Some(value.clone())),
        }))
    }
    pub(crate) fn check(
        id: &str,
        r: &CheckSourceRequest,
        v: Option<&Context>,
    ) -> Result<Option<Self>, InvocationError> {
        Self::new(id, CHECK_SOURCE, v, || check_payload(r))
    }
    pub(crate) fn pull(
        id: &str,
        r: &PullRequest,
        v: Option<&Context>,
    ) -> Result<Option<Self>, InvocationError> {
        Self::new(id, PULL_SOURCE, v, || pull_payload(r))
    }
    pub(crate) fn binding(
        id: &str,
        operation: &'static str,
        b: &openbindings::Binding,
        v: Option<&Context>,
    ) -> Result<Option<Self>, InvocationError> {
        Self::new(id, operation, v, || {
            BindingRequest::new(b.document().clone(), b.key().to_owned())
                .to_json_with_limits(crate::document_limits::json())
                .map_err(|_| InvocationError::frame_protocol())
        })
    }
}
pub(crate) async fn run<T>(answer: Option<Answer>, future: impl Future<Output = T>) -> T {
    match answer {
        Some(answer) => CURRENT.scope(answer, future).await,
        None => future.await,
    }
}
pub(super) fn take(id: &str, op: &str, request: &JsonValue) -> Option<Context> {
    CURRENT
        .try_with(|answer| {
            (answer.recipient == id
                && answer.operation == op
                && answer.request.bytes() == request.bytes())
            .then(|| answer.value.take())
            .flatten()
        })
        .ok()
        .flatten()
}
