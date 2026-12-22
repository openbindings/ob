//! [reusable] Design B: the smallest reusable layer over the same SDK calls.
//! Decisions B-1 .. B-8 are made once, in `OperationHost`; CLI and HTTP are
//! adapters over `call`. The refund-specific wiring is `refund_host` alone.
//! Not a registry: the caller passes the OBI, implementations and config.

use crate::convert;
use crate::native::{Caller, Cancel, Problem, RefundService};
use crate::plumbing::{self, HostConfig, HostHandle, HttpRequest, HttpResponse};
use openbindings::{ConformantDocument, JsonValue, validate_document};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

/// A native implementation of one declared operation: admitted input in, encoded output out.
pub type Implementation =
    Box<dyn Fn(&Caller, &JsonValue, &Cancel) -> Result<Vec<u8>, Problem> + Send + Sync>;

pub struct OperationHost {
    document: ConformantDocument,
    implementations: HashMap<String, Implementation>,
    config: Arc<HostConfig>,
}

impl OperationHost {
    /// `implementations` are named by operation key or alias, at most one per
    /// operation. `consumes` lists the (dependency key, operation key) pairs
    /// those implementations rely on.
    pub fn new(
        obi: &[u8],
        implementations: Vec<(&str, Implementation)>,
        consumes: &[(&str, &str)],
        config: Arc<HostConfig>,
    ) -> Result<Self, Problem> {
        // B-1 only a conformant OBI is used.
        let document = validate_document(obi)
            .ok()
            .and_then(|validation| validation.conformant())
            .ok_or(Problem::InvalidObi)?;
        // B-2 every consumed dependency is declared for its operation.
        for (dependency, operation) in consumes {
            if document
                .dependency(dependency)
                .is_none_or(|declared| declared.operation_key() != *operation)
            {
                return Err(Problem::MissingDependency((*dependency).to_owned()));
            }
        }
        // Each implementation names a declared operation, resolved by the SDK;
        // a second one for the same operation (by key or alias) is a setup error.
        let mut by_key = HashMap::new();
        for (name, implementation) in implementations {
            let operation = document.operation_identified_by(name).ok_or_else(|| {
                Problem::HostFailure(format!(
                    "implementation {name:?} names no declared operation"
                ))
            })?;
            match by_key.entry(operation.key().to_owned()) {
                Entry::Occupied(_) => {
                    return Err(Problem::HostFailure(format!(
                        "operation {:?} has more than one implementation",
                        operation.key()
                    )));
                }
                Entry::Vacant(slot) => {
                    slot.insert(implementation);
                }
            }
        }
        Ok(Self {
            document,
            implementations: by_key,
            config,
        })
    }

    /// One call, identical for every transport and for in-process byte callers.
    pub fn call(
        &self,
        name: Option<&str>,
        token: Option<&str>,
        input: &[u8],
    ) -> Result<Vec<u8>, Problem> {
        // B-3 an operation name is required.
        let name = name.ok_or(Problem::MissingOperation)?;
        // B-4 the SDK resolves a key or alias to a declared operation.
        let operation = self
            .document
            .operation_identified_by(name)
            .ok_or(Problem::UnknownOperation)?;
        // B-5 dispatch on the resolved key; declared but unserved operations are refused.
        let implementation = self
            .implementations
            .get(operation.key())
            .ok_or_else(|| Problem::UnimplementedOperation(operation.key().to_owned()))?;
        // B-6 the caller comes from trusted host state.
        let caller = self.config.caller(token)?;
        // B-7 input is bounded, then admitted by the SDK parser.
        let limits = self.config.limits;
        if input.len() > limits.max_request_bytes {
            return Err(Problem::RequestTooLarge);
        }
        let value =
            convert::parse_json(input, limits.max_request_bytes).map_err(Problem::InvalidInput)?;
        // B-8 the call runs under the configured deadline.
        implementation(caller, &value, &Cancel::with_deadline(limits.deadline))
    }

    pub fn cli(&self, name: Option<&str>, token: Option<&str>, input: &[u8]) -> (Vec<u8>, i32) {
        plumbing::cli_outcome(self.call(name, token, input))
    }

    pub fn serve_http(self: Arc<Self>, max_connections: usize) -> Result<HostHandle, Problem> {
        let limits = self.config.limits;
        let handler: plumbing::Handler = Arc::new(move |request: HttpRequest| {
            let result = plumbing::operation_name(&request)
                .and_then(|name| self.call(name, request.bearer.as_deref(), &request.body));
            Some(match result {
                Ok(body) => HttpResponse { status: 200, body },
                Err(problem) => plumbing::problem_response(&problem),
            })
        });
        plumbing::serve_loopback(max_connections, limits, handler)
            .map_err(|_| Problem::HostFailure("cannot listen on loopback".into()))
    }
}

/// [reusable:refund] The refund application's only wiring in design B.
pub fn refund_host(
    obi: &[u8],
    service: Arc<RefundService>,
    config: Arc<HostConfig>,
) -> Result<OperationHost, Problem> {
    let refund_order: Implementation =
        Box::new(move |caller: &Caller, input: &JsonValue, cancel: &Cancel| {
            let request = convert::refund_request(input)?;
            service
                .refund_order(caller, &request, cancel)
                .map(|refunded| convert::refunded_body(&refunded))
        });
    OperationHost::new(
        obi,
        vec![("refundOrder", refund_order)],
        &[("refundApproval", "approveRefund")],
        config,
    )
}
