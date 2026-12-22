//! [native] The merchant's refund implementation, callable in process.
//! It knows nothing about OBI documents, transports or JSON: hosts convert at
//! their edges (convert.rs) and pass trusted caller state explicitly.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Input of `refundOrder`. Caller and recipient are deliberately absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundRequest {
    pub order_id: String,
    pub amount_cents: u64,
    pub idempotency_key: String,
}

/// The caller, established by the host from trusted state, never from a request body.
#[derive(Clone, Debug)]
pub struct Caller {
    pub id: String,
    pub may_refund: bool,
}

/// A captured order known to the merchant. The refund recipient comes from here.
#[derive(Clone, Debug)]
pub struct Order {
    pub captured_cents: u64,
    pub recipient: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refunded {
    pub refund_id: String,
    pub order_id: String,
    pub amount_cents: u64,
    pub recipient: String,
    /// True when an earlier attempt with this key made the effect.
    pub duplicate: bool,
}

/// Input of `approveRefund`, consumed through the `refundApproval` dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub order_id: String,
    pub amount_cents: u64,
    pub caller_id: String,
    pub recipient: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved,
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalFailure {
    Unavailable(String),
    Cancelled,
}

/// The replaceable `refundApproval` dependency. Suppliers own their data and credentials.
pub trait Approver: Send + Sync {
    fn approve(
        &self,
        request: &ApprovalRequest,
        cancel: &Cancel,
    ) -> Result<ApprovalDecision, ApprovalFailure>;
}

/// Every outcome other than a refund. Hosts produce the first group; the
/// native implementation the rest. One code per variant, on every transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    InvalidObi,
    MissingDependency(String),
    HostFailure(String),
    NotFound,
    MissingOperation,
    UnknownOperation,
    UnimplementedOperation(String),
    RequestTooLarge,
    Unauthorized,
    InvalidInput(String),
    UnknownOrder,
    ApprovalRejected(String),
    ApprovalUnavailable(String),
    Cancelled,
    InProgress,
    IdempotencyConflict,
    EffectUnknown,
}

impl Problem {
    pub fn code(&self) -> &'static str {
        match self {
            Problem::InvalidObi => "invalid-obi",
            Problem::MissingDependency(_) => "missing-dependency",
            Problem::HostFailure(_) => "host-failure",
            Problem::NotFound => "not-found",
            Problem::MissingOperation => "missing-operation",
            Problem::UnknownOperation => "unknown-operation",
            Problem::UnimplementedOperation(_) => "unimplemented-operation",
            Problem::RequestTooLarge => "request-too-large",
            Problem::Unauthorized => "unauthorized",
            Problem::InvalidInput(_) => "invalid-input",
            Problem::UnknownOrder => "unknown-order",
            Problem::ApprovalRejected(_) => "approval-rejected",
            Problem::ApprovalUnavailable(_) => "approval-unavailable",
            Problem::Cancelled => "cancelled",
            Problem::InProgress => "in-progress",
            Problem::IdempotencyConflict => "idempotency-conflict",
            Problem::EffectUnknown => "effect-unknown",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Problem::MissingDependency(detail)
            | Problem::HostFailure(detail)
            | Problem::UnimplementedOperation(detail)
            | Problem::InvalidInput(detail)
            | Problem::ApprovalRejected(detail)
            | Problem::ApprovalUnavailable(detail) => Some(detail.as_str()),
            _ => None,
        }
    }
}

/// Cooperative cancellation: an explicit flag and an optional deadline.
#[derive(Clone, Debug, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_deadline(after: Duration) -> Self {
        Self {
            flag: Arc::default(),
            deadline: Instant::now().checked_add(after),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst) || self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Time left before the deadline; `None` when there is no deadline.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }
}

/// Simulated payment provider: each refund effect is one ledger line. No money moves.
struct Provider {
    ledger: PathBuf,
}

impl Provider {
    fn refund(&self, refunded: &Refunded) -> io::Result<()> {
        let line = format!(
            "{} {} {} {}\n",
            refunded.refund_id, refunded.order_id, refunded.amount_cents, refunded.recipient
        );
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.ledger)?;
        file.write_all(line.as_bytes())
    }
}

/// The provider effects recorded under a state directory, one per refund.
pub fn provider_effects(state_dir: &Path) -> Vec<String> {
    fs::read_to_string(state_dir.join("payments.log"))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

enum Reservation {
    Reserved,
    Pending(Option<String>),
    Done {
        fingerprint: String,
        refund_id: String,
        recipient: String,
    },
}

/// Lowercase hex: distinct texts give distinct names with no separator, line
/// break or case-folding collision.
fn hex(text: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.bytes() {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0xf)]));
    }
    out
}

/// One file per idempotency key under `state_dir/keys`, named by the key's hex
/// so keys differing only in case stay distinct on case-insensitive
/// filesystems. `create_new` lets only the first attempt reach the provider,
/// across threads and across processes sharing the directory on one local
/// filesystem.
struct Keys {
    dir: PathBuf,
}

impl Keys {
    fn reserve(&self, key: &str, fingerprint: &str) -> io::Result<Reservation> {
        let path = self.dir.join(hex(key));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => match file.write_all(format!("pending\n{fingerprint}\n").as_bytes()) {
                Ok(()) => Ok(Reservation::Reserved),
                Err(error) => {
                    let _ = fs::remove_file(&path);
                    Err(error)
                }
            },
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let text = fs::read_to_string(&path)?;
                let mut lines = text.lines();
                Ok(
                    match (lines.next(), lines.next(), lines.next(), lines.next()) {
                        (Some("done"), Some(fingerprint), Some(refund_id), Some(recipient)) => {
                            Reservation::Done {
                                fingerprint: fingerprint.to_owned(),
                                refund_id: refund_id.to_owned(),
                                recipient: recipient.to_owned(),
                            }
                        }
                        // Includes a reservation whose first line is still being written.
                        (_, fingerprint, _, _) => {
                            Reservation::Pending(fingerprint.map(str::to_owned))
                        }
                    },
                )
            }
            Err(error) => Err(error),
        }
    }

    fn finish(&self, key: &str, fingerprint: &str, refunded: &Refunded) -> io::Result<()> {
        // Hex names never contain '.', so this name cannot be another key.
        let name = hex(key);
        let staged = self.dir.join(format!("{name}.done"));
        let record = format!(
            "done\n{fingerprint}\n{}\n{}\n",
            refunded.refund_id, refunded.recipient
        );
        fs::write(&staged, record)?;
        fs::rename(staged, self.dir.join(name))
    }

    fn release(&self, key: &str) {
        let _ = fs::remove_file(self.dir.join(hex(key)));
    }
}

fn is_token(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The native `refundOrder` implementation with its approval dependency supplied.
pub struct RefundService {
    orders: HashMap<String, Order>,
    approver: Arc<dyn Approver>,
    provider: Provider,
    keys: Keys,
}

impl RefundService {
    pub fn new(
        orders: HashMap<String, Order>,
        approver: Arc<dyn Approver>,
        state_dir: &Path,
    ) -> io::Result<Self> {
        // Recipients reach the ledger and key records, so they must be single safe tokens.
        if orders.values().any(|order| !is_token(&order.recipient)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "an order recipient is not a safe token",
            ));
        }
        let keys = state_dir.join("keys");
        fs::create_dir_all(&keys)?;
        Ok(Self {
            orders,
            approver,
            provider: Provider {
                ledger: state_dir.join("payments.log"),
            },
            keys: Keys { dir: keys },
        })
    }

    pub fn refund_order(
        &self,
        caller: &Caller,
        request: &RefundRequest,
        cancel: &Cancel,
    ) -> Result<Refunded, Problem> {
        if !caller.may_refund {
            return Err(Problem::Unauthorized);
        }
        for (field, value) in [
            ("orderId", &request.order_id),
            ("idempotencyKey", &request.idempotency_key),
        ] {
            if !is_token(value) {
                return Err(Problem::InvalidInput(format!(
                    "{field} must be 1 to 64 of A-Z a-z 0-9 - _"
                )));
            }
        }
        if request.amount_cents == 0 {
            return Err(Problem::InvalidInput(
                "amountCents must be at least 1".into(),
            ));
        }
        let order = self
            .orders
            .get(&request.order_id)
            .ok_or(Problem::UnknownOrder)?;
        if request.amount_cents > order.captured_cents {
            return Err(Problem::InvalidInput(
                "amountCents exceeds the captured amount".into(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(Problem::Cancelled);
        }

        let key = request.idempotency_key.as_str();
        // Everything the effect depends on, including who asked and who is paid.
        // Hex parts joined by ':' cannot collide, and hold no token or line break.
        let fingerprint = [
            request.order_id.as_str(),
            request.amount_cents.to_string().as_str(),
            caller.id.as_str(),
            order.recipient.as_str(),
        ]
        .map(hex)
        .join(":");
        let store = |_: io::Error| Problem::HostFailure("idempotency store is unavailable".into());
        match self.keys.reserve(key, &fingerprint).map_err(store)? {
            Reservation::Reserved => {}
            Reservation::Pending(Some(held)) if held != fingerprint => {
                return Err(Problem::IdempotencyConflict);
            }
            Reservation::Pending(_) => return Err(Problem::InProgress),
            Reservation::Done {
                fingerprint: held, ..
            } if held != fingerprint => {
                return Err(Problem::IdempotencyConflict);
            }
            Reservation::Done {
                refund_id,
                recipient,
                ..
            } => {
                return Ok(Refunded {
                    refund_id,
                    order_id: request.order_id.clone(),
                    amount_cents: request.amount_cents,
                    recipient,
                    duplicate: true,
                });
            }
        }

        // The key is held from here; every exit before the effect releases it.
        let approval = ApprovalRequest {
            order_id: request.order_id.clone(),
            amount_cents: request.amount_cents,
            caller_id: caller.id.clone(),
            recipient: order.recipient.clone(),
        };
        let refused = match self.approver.approve(&approval, cancel) {
            // Last cancellation check before the effect.
            Ok(ApprovalDecision::Approved) if !cancel.is_cancelled() => None,
            Ok(ApprovalDecision::Approved) | Err(ApprovalFailure::Cancelled) => {
                Some(Problem::Cancelled)
            }
            Ok(ApprovalDecision::Rejected(reason)) => Some(Problem::ApprovalRejected(reason)),
            Err(ApprovalFailure::Unavailable(why)) => Some(Problem::ApprovalUnavailable(why)),
        };
        if let Some(problem) = refused {
            self.keys.release(key);
            return Err(problem);
        }

        let refunded = Refunded {
            refund_id: format!("rf-{key}"),
            order_id: request.order_id.clone(),
            amount_cents: request.amount_cents,
            recipient: order.recipient.clone(),
            duplicate: false,
        };
        // A failed provider call has an unknown outcome, so the key stays held.
        self.provider
            .refund(&refunded)
            .map_err(|_| Problem::EffectUnknown)?;
        // If recording fails the key stays pending: repeats get in-progress, never a second effect.
        let _ = self.keys.finish(key, &fingerprint, &refunded);
        Ok(refunded)
    }
}
