//! [direct] Design A: each entry point wires the SDK itself. Decisions are
//! tagged A-1 .. A-8; every tag appears once in the CLI path and once in the
//! HTTP path, so changing a decision means changing it twice. Shared plumbing
//! and conversions are called, not copied.

use crate::convert;
use crate::native::{Cancel, Problem, RefundService};
use crate::plumbing::{self, HostConfig, HostHandle, HttpRequest, HttpResponse};
use openbindings::{ConformantDocument, validate_document};
use std::sync::Arc;

/// One CLI invocation over an already-selected OBI: (stdout body, exit code).
pub fn cli(
    obi: &[u8],
    service: &RefundService,
    config: &HostConfig,
    operation: Option<&str>,
    token: Option<&str>,
    input: &[u8],
) -> (Vec<u8>, i32) {
    plumbing::cli_outcome(cli_call(obi, service, config, operation, token, input))
}

fn cli_call(
    obi: &[u8],
    service: &RefundService,
    config: &HostConfig,
    operation: Option<&str>,
    token: Option<&str>,
    input: &[u8],
) -> Result<Vec<u8>, Problem> {
    // A-1 only a conformant OBI is used.
    let document = validate_document(obi)
        .ok()
        .and_then(|validation| validation.conformant())
        .ok_or(Problem::InvalidObi)?;
    // A-2 the OBI declares the approval dependency this implementation consumes.
    if document
        .dependency("refundApproval")
        .is_none_or(|dependency| dependency.operation_key() != "approveRefund")
    {
        return Err(Problem::MissingDependency("refundApproval".into()));
    }
    // A-3 an operation name is required.
    let name = operation.ok_or(Problem::MissingOperation)?;
    // A-4 the SDK resolves a key or alias to a declared operation.
    let operation = document
        .operation_identified_by(name)
        .ok_or(Problem::UnknownOperation)?;
    // A-5 dispatch on the resolved key; declared but unserved operations are refused.
    match operation.key() {
        "refundOrder" => {
            // A-6 the caller comes from trusted host state.
            let caller = config.caller(token)?;
            // A-7 input is bounded, then admitted by the SDK parser.
            if input.len() > config.limits.max_request_bytes {
                return Err(Problem::RequestTooLarge);
            }
            let value = convert::parse_json(input, config.limits.max_request_bytes)
                .map_err(Problem::InvalidInput)?;
            let request = convert::refund_request(&value)?;
            // A-8 the call runs under the configured deadline.
            let cancel = Cancel::with_deadline(config.limits.deadline);
            service
                .refund_order(caller, &request, &cancel)
                .map(|refunded| convert::refunded_body(&refunded))
        }
        key => Err(Problem::UnimplementedOperation(key.to_owned())),
    }
}

/// A one-shot loopback HTTP host over an already-selected OBI.
pub fn serve_http(
    obi: &[u8],
    service: Arc<RefundService>,
    config: Arc<HostConfig>,
    max_connections: usize,
) -> Result<HostHandle, Problem> {
    // A-1 (repeated) only a conformant OBI is used.
    let document = validate_document(obi)
        .ok()
        .and_then(|validation| validation.conformant())
        .ok_or(Problem::InvalidObi)?;
    // A-2 (repeated) the approval dependency is declared.
    if document
        .dependency("refundApproval")
        .is_none_or(|dependency| dependency.operation_key() != "approveRefund")
    {
        return Err(Problem::MissingDependency("refundApproval".into()));
    }
    let limits = config.limits;
    let handler: plumbing::Handler = Arc::new(move |request: HttpRequest| {
        Some(match http_call(&document, &service, &config, &request) {
            Ok(body) => HttpResponse { status: 200, body },
            Err(problem) => plumbing::problem_response(&problem),
        })
    });
    plumbing::serve_loopback(max_connections, limits, handler)
        .map_err(|_| Problem::HostFailure("cannot listen on loopback".into()))
}

fn http_call(
    document: &ConformantDocument,
    service: &RefundService,
    config: &HostConfig,
    request: &HttpRequest,
) -> Result<Vec<u8>, Problem> {
    // A-3 (repeated) an operation name is required.
    let name = plumbing::operation_name(request)?.ok_or(Problem::MissingOperation)?;
    // A-4 (repeated) the SDK resolves the name.
    let operation = document
        .operation_identified_by(name)
        .ok_or(Problem::UnknownOperation)?;
    // A-5 (repeated) dispatch on the resolved key.
    match operation.key() {
        "refundOrder" => {
            // A-6 (repeated) the caller comes from the bearer token's host entry.
            let caller = config.caller(request.bearer.as_deref())?;
            // A-7 (repeated) framing bounded the body; the SDK parser admits it.
            let value = convert::parse_json(&request.body, config.limits.max_request_bytes)
                .map_err(Problem::InvalidInput)?;
            let input = convert::refund_request(&value)?;
            // A-8 (repeated) the call runs under the configured deadline.
            let cancel = Cancel::with_deadline(config.limits.deadline);
            service
                .refund_order(caller, &input, &cancel)
                .map(|refunded| convert::refunded_body(&refunded))
        }
        key => Err(Problem::UnimplementedOperation(key.to_owned())),
    }
}
