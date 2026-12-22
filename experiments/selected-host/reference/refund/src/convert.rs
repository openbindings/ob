//! [conversions] Every JSON <-> native conversion, in one place. Each runs
//! once at a transport edge; in-process callers use the native types and see
//! no JSON. Text is admitted once by the SDK parser and read field by field;
//! output is encoded once from native values. Nothing is re-serialized and
//! re-parsed in between.
//!
//! C1 bytes -> JsonValue (SDK, bounded)      C2 JsonValue -> RefundRequest
//! C3 Refunded -> bytes                      C4 Problem -> bytes
//! C5 ApprovalRequest -> bytes               C6 JsonValue -> ApprovalRequest
//! C7 ApprovalDecision -> bytes              C8 JsonValue -> ApprovalDecision
//! C9 JsonValue -> HostConfig

use crate::approval::ApprovalPolicy;
use crate::native::{
    ApprovalDecision, ApprovalRequest, Caller, Order, Problem, RefundRequest, Refunded,
};
use crate::plumbing::{ApprovalChoice, HostConfig, Limits};
use openbindings::{JsonLimits, JsonRef, JsonValue};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// C1: admit untrusted bytes through the SDK parser under host limits.
pub fn parse_json(bytes: &[u8], max_bytes: usize) -> Result<JsonValue, String> {
    let mut limits = JsonLimits::default();
    limits.max_bytes = max_bytes;
    limits.max_depth = 16;
    limits.max_nodes = 4096;
    let value = JsonValue::parse_with_limits(bytes, limits)
        .map_err(|error| format!("not admissible JSON ({})", error.code()))?;
    if value.has_duplicate_names() {
        return Err("an object repeats a member name".into());
    }
    Ok(value)
}

/// C2. Unknown members are refused, so a body cannot name a caller or recipient.
pub fn refund_request(value: &JsonValue) -> Result<RefundRequest, Problem> {
    let read = || -> Result<RefundRequest, String> {
        let input = closed(value.view(), &["orderId", "amountCents", "idempotencyKey"])?;
        Ok(RefundRequest {
            order_id: text(input, "orderId")?,
            amount_cents: count(input, "amountCents")?,
            idempotency_key: text(input, "idempotencyKey")?,
        })
    };
    read().map_err(Problem::InvalidInput)
}

/// C3
pub fn refunded_body(refunded: &Refunded) -> Vec<u8> {
    let mut object = Map::new();
    object.insert("refundId".into(), Value::from(refunded.refund_id.as_str()));
    object.insert("orderId".into(), Value::from(refunded.order_id.as_str()));
    object.insert("amountCents".into(), Value::from(refunded.amount_cents));
    object.insert("recipient".into(), Value::from(refunded.recipient.as_str()));
    object.insert("duplicate".into(), Value::from(refunded.duplicate));
    encode(object)
}

/// C4
pub fn problem_body(problem: &Problem) -> Vec<u8> {
    let mut object = Map::new();
    object.insert("problem".into(), Value::from(problem.code()));
    if let Some(detail) = problem.detail() {
        object.insert("detail".into(), Value::from(detail));
    }
    encode(object)
}

/// C5
pub fn approval_request_body(request: &ApprovalRequest) -> Vec<u8> {
    let mut object = Map::new();
    object.insert("orderId".into(), Value::from(request.order_id.as_str()));
    object.insert("amountCents".into(), Value::from(request.amount_cents));
    object.insert("callerId".into(), Value::from(request.caller_id.as_str()));
    object.insert("recipient".into(), Value::from(request.recipient.as_str()));
    encode(object)
}

/// C6
pub fn approval_request(value: &JsonValue) -> Result<ApprovalRequest, String> {
    let input = closed(
        value.view(),
        &["orderId", "amountCents", "callerId", "recipient"],
    )?;
    Ok(ApprovalRequest {
        order_id: text(input, "orderId")?,
        amount_cents: count(input, "amountCents")?,
        caller_id: text(input, "callerId")?,
        recipient: text(input, "recipient")?,
    })
}

/// C7
pub fn approval_decision_body(decision: &ApprovalDecision) -> Vec<u8> {
    let mut object = Map::new();
    match decision {
        ApprovalDecision::Approved => {
            object.insert("approved".into(), Value::from(true));
        }
        ApprovalDecision::Rejected(reason) => {
            object.insert("approved".into(), Value::from(false));
            object.insert("reason".into(), Value::from(reason.as_str()));
        }
    }
    encode(object)
}

/// C8
pub fn approval_decision(value: &JsonValue) -> Result<ApprovalDecision, String> {
    let output = closed(value.view(), &["approved", "reason"])?;
    if flag(output, "approved")? {
        Ok(ApprovalDecision::Approved)
    } else {
        let reason = output
            .get("reason")
            .map(|_| text(output, "reason"))
            .transpose()?;
        Ok(ApprovalDecision::Rejected(
            reason.unwrap_or_else(|| "rejected".into()),
        ))
    }
}

/// C9: trusted host config. Relative paths resolve against `base`, the config file's directory.
pub fn host_config(value: &JsonValue, base: &Path) -> Result<HostConfig, String> {
    let root = closed(
        value.view(),
        &[
            "stateDir",
            "deadlineMs",
            "ioTimeoutMs",
            "callers",
            "orders",
            "approval",
        ],
    )?;
    let mut limits = Limits::default();
    if root.get("deadlineMs").is_some() {
        limits.deadline = Duration::from_millis(count(root, "deadlineMs")?);
    }
    if root.get("ioTimeoutMs").is_some() {
        limits.io_timeout = Duration::from_millis(count(root, "ioTimeoutMs")?.max(1));
    }
    let mut callers = HashMap::new();
    for (token, entry) in entries(root, "callers")? {
        let entry = closed(entry, &["id", "mayRefund"])?;
        let caller = Caller {
            id: text(entry, "id")?,
            may_refund: flag(entry, "mayRefund")?,
        };
        callers.insert(token, caller);
    }
    let mut orders = HashMap::new();
    for (id, entry) in entries(root, "orders")? {
        let entry = closed(entry, &["capturedCents", "recipient"])?;
        let order = Order {
            captured_cents: count(entry, "capturedCents")?,
            recipient: text(entry, "recipient")?,
        };
        orders.insert(id, order);
    }
    let approval = closed(
        root.get("approval").ok_or("approval is required")?,
        &["local", "remote"],
    )?;
    let approval = match (approval.get("local"), approval.get("remote")) {
        (Some(local), None) => {
            let local = closed(local, &["maxAutoApproveCents"])?;
            ApprovalChoice::Local(ApprovalPolicy {
                max_auto_approve_cents: count(local, "maxAutoApproveCents")?,
            })
        }
        (None, Some(remote)) => {
            let remote = closed(remote, &["address", "credentialFile"])?;
            ApprovalChoice::Remote {
                address: text(remote, "address")?
                    .parse::<SocketAddr>()
                    .map_err(|_| "approval.remote.address must be ip:port")?,
                credential_file: base.join(text(remote, "credentialFile")?),
            }
        }
        _ => return Err("approval needs exactly one of local or remote".into()),
    };
    Ok(HostConfig {
        state_dir: base.join(PathBuf::from(text(root, "stateDir")?)),
        callers,
        orders,
        approval,
        limits,
    })
}

fn encode(object: Map<String, Value>) -> Vec<u8> {
    serde_json::to_vec(&Value::Object(object)).expect("a JSON map encodes")
}

fn closed<'a>(view: JsonRef<'a>, allowed: &[&str]) -> Result<JsonRef<'a>, String> {
    let members = view.members().ok_or("expected an object")?;
    for member in members {
        let known = member
            .name
            .as_str()
            .is_some_and(|name| allowed.contains(&&*name));
        if !known {
            return Err("unexpected member".into());
        }
    }
    Ok(view)
}

fn text(view: JsonRef<'_>, name: &str) -> Result<String, String> {
    view.get(name)
        .and_then(|value| value.as_str())
        .map(|value| value.into_owned())
        .ok_or_else(|| format!("{name} must be a string"))
}

fn count(view: JsonRef<'_>, name: &str) -> Result<u64, String> {
    view.get(name)
        .and_then(|value| value.as_number())
        .and_then(|number| number.to_u64())
        .ok_or_else(|| format!("{name} must be a non-negative integer"))
}

fn flag(view: JsonRef<'_>, name: &str) -> Result<bool, String> {
    view.get(name)
        .and_then(|value| value.as_bool())
        .ok_or_else(|| format!("{name} must be a boolean"))
}

fn entries<'a>(view: JsonRef<'a>, name: &str) -> Result<Vec<(String, JsonRef<'a>)>, String> {
    let members = view
        .get(name)
        .and_then(|value| value.members())
        .ok_or_else(|| format!("{name} must be an object"))?;
    members
        .map(|member| {
            member
                .name
                .as_str()
                .map(|key| (key.into_owned(), member.value))
                .ok_or_else(|| format!("{name} has an unreadable key"))
        })
        .collect()
}
