//! [supplier] Realizations of the `refundApproval` dependency. Both apply the
//! same `ApprovalPolicy`. Each owns its policy data; only the remote client
//! holds the approval credential. The merchant sees `dyn Approver` alone.

use crate::convert;
use crate::native::{ApprovalDecision, ApprovalFailure, ApprovalRequest, Approver, Cancel};
use crate::plumbing::{self, HostHandle, HttpRequest, HttpResponse, Limits};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

const APPROVE_PATH: &str = "/operations/approveRefund";

/// Approval data: the one rule both suppliers apply.
#[derive(Clone, Copy, Debug)]
pub struct ApprovalPolicy {
    pub max_auto_approve_cents: u64,
}

impl ApprovalPolicy {
    pub fn decide(&self, request: &ApprovalRequest) -> ApprovalDecision {
        if request.amount_cents <= self.max_auto_approve_cents {
            ApprovalDecision::Approved
        } else {
            ApprovalDecision::Rejected("amount needs manual review".into())
        }
    }
}

/// In-process supplier.
pub struct LocalApprover {
    policy: ApprovalPolicy,
}

impl LocalApprover {
    pub fn new(policy: ApprovalPolicy) -> Self {
        Self { policy }
    }
}

impl Approver for LocalApprover {
    fn approve(
        &self,
        request: &ApprovalRequest,
        cancel: &Cancel,
    ) -> Result<ApprovalDecision, ApprovalFailure> {
        if cancel.is_cancelled() {
            return Err(ApprovalFailure::Cancelled);
        }
        Ok(self.policy.decide(request))
    }
}

/// Loopback supplier: one bounded request per decision, no retry, no fallback.
pub struct RemoteApprover {
    address: SocketAddr,
    credential: String,
    limits: Limits,
}

impl RemoteApprover {
    pub fn new(address: SocketAddr, credential: String, limits: Limits) -> Result<Self, String> {
        if !address.ip().is_loopback() {
            return Err("remote approval must be on loopback".into());
        }
        Ok(Self {
            address,
            credential,
            limits,
        })
    }
}

impl Approver for RemoteApprover {
    fn approve(
        &self,
        request: &ApprovalRequest,
        cancel: &Cancel,
    ) -> Result<ApprovalDecision, ApprovalFailure> {
        let timeout = cancel.remaining().map_or(self.limits.io_timeout, |left| {
            left.min(self.limits.io_timeout)
        });
        if cancel.is_cancelled() || timeout.is_zero() {
            return Err(ApprovalFailure::Cancelled);
        }
        // When the deadline sets the timeout, timing out is the cancellation.
        let deadline_bound = timeout < self.limits.io_timeout;
        let body = convert::approval_request_body(request);
        let response = plumbing::post(
            self.address,
            APPROVE_PATH,
            Some(&self.credential),
            &body,
            timeout,
            self.limits.max_response_bytes,
        );
        match response {
            // A decision arriving after cancellation is not acted on.
            _ if cancel.is_cancelled() => Err(ApprovalFailure::Cancelled),
            Err(error)
                if deadline_bound
                    && matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
            {
                Err(ApprovalFailure::Cancelled)
            }
            Err(error) => Err(ApprovalFailure::Unavailable(format!(
                "no approval response ({:?})",
                error.kind()
            ))),
            Ok(HttpResponse { status: 200, body }) => {
                convert::parse_json(&body, self.limits.max_response_bytes)
                    .and_then(|value| convert::approval_decision(&value))
                    .map_err(ApprovalFailure::Unavailable)
            }
            Ok(HttpResponse { status: 401, .. }) => Err(ApprovalFailure::Unavailable(
                "approval supplier refused the credential".into(),
            )),
            Ok(HttpResponse { status, .. }) => Err(ApprovalFailure::Unavailable(format!(
                "approval supplier answered {status}"
            ))),
        }
    }
}

/// How the simulated remote supplier treats each well-formed, authorised request.
#[derive(Clone, Copy, Debug)]
pub enum RemoteBehavior {
    Decide,
    Delay(Duration),
    /// Decide, then close the connection without answering (a lost response).
    DropResponse,
}

/// Simulated remote approval supplier on 127.0.0.1, built on the shared host plumbing.
pub struct ApprovalServer {
    host: HostHandle,
    seen: Arc<AtomicUsize>,
    refused: Arc<AtomicUsize>,
}

impl ApprovalServer {
    pub fn spawn(
        policy: ApprovalPolicy,
        credential: String,
        behavior: RemoteBehavior,
        limits: Limits,
        max_connections: usize,
    ) -> io::Result<Self> {
        let seen = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(AtomicUsize::new(0));
        let (seen_by, refused_by) = (seen.clone(), refused.clone());
        let empty = |status: u16| {
            Some(HttpResponse {
                status,
                body: Vec::new(),
            })
        };
        let handler: plumbing::Handler = Arc::new(move |request: HttpRequest| {
            if request.method != "POST" || request.path != APPROVE_PATH {
                return empty(404);
            }
            if request.bearer.as_deref() != Some(credential.as_str()) {
                refused_by.fetch_add(1, Ordering::SeqCst);
                return empty(401);
            }
            let decoded = convert::parse_json(&request.body, limits.max_request_bytes)
                .and_then(|value| convert::approval_request(&value));
            let Ok(approval) = decoded else {
                return empty(400);
            };
            seen_by.fetch_add(1, Ordering::SeqCst);
            match behavior {
                RemoteBehavior::Decide => {}
                RemoteBehavior::Delay(pause) => thread::sleep(pause),
                RemoteBehavior::DropResponse => return None,
            }
            Some(HttpResponse {
                status: 200,
                body: convert::approval_decision_body(&policy.decide(&approval)),
            })
        });
        let host = plumbing::serve_loopback(max_connections, limits, handler)?;
        Ok(Self {
            host,
            seen,
            refused,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.host.address
    }

    /// Authorised, well-formed approval requests received.
    pub fn seen(&self) -> usize {
        self.seen.load(Ordering::SeqCst)
    }

    /// Requests refused for a wrong or missing credential.
    pub fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }
}
