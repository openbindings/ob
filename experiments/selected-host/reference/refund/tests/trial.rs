//! Both designs x both transports x both approval suppliers, plus in-process
//! calls. Everything runs on 127.0.0.1 with ephemeral ports. Each test's state
//! lives in its own newly created directory under `std::env::temp_dir()`,
//! removed when the test is done; no existing path is reused or cleared. No
//! live services; payments are simulated.

use openbindings::JsonValue;
use refund_trial::approval::{
    ApprovalPolicy, ApprovalServer, LocalApprover, RemoteApprover, RemoteBehavior,
};
use refund_trial::native::{
    ApprovalDecision, ApprovalFailure, ApprovalRequest, Approver, Caller, Cancel, Order, Problem,
    RefundRequest, RefundService, Refunded, provider_effects,
};
use refund_trial::plumbing::{self, HostConfig, HostHandle, Limits};
use refund_trial::{direct, reusable};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OBI: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/refund.obi.json");
const CLERK: &str = "tok-clerk";
const MANAGER: &str = "tok-manager";
const VIEWER: &str = "tok-viewer";
const CREDENTIAL: &str = "approval-secret-1";
const APPROVAL_LIMIT: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Wiring {
    Direct,
    Reusable,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Transport {
    Cli,
    Http,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Supplier {
    Local,
    Remote,
}

const WIRINGS: [Wiring; 2] = [Wiring::Direct, Wiring::Reusable];
const TRANSPORTS: [Transport; 2] = [Transport::Cli, Transport::Http];
const BOTH: [Supplier; 2] = [Supplier::Local, Supplier::Remote];

struct Setup {
    supplier: Supplier,
    behavior: RemoteBehavior,
    deadline_ms: u64,
    credential: &'static str,
}

impl Setup {
    fn new(supplier: Supplier) -> Self {
        Self {
            supplier,
            behavior: RemoteBehavior::Decide,
            deadline_ms: 3000,
            credential: CREDENTIAL,
        }
    }
}

static UNIQUE: AtomicUsize = AtomicUsize::new(0);

/// A directory this test run created; only it is removed, when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir(label: &str) -> TempDir {
    let run = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    loop {
        let n = UNIQUE.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "refund-trial-{}-{run}-{n}-{label}",
            std::process::id()
        ));
        // `create_dir` fails on an existing path, so nothing pre-existing is adopted.
        match std::fs::create_dir(&dir) {
            Ok(()) => return TempDir(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create {}: {error}", dir.display()),
        }
    }
}

fn quoted(path: &Path) -> String {
    serde_json::to_string(path.to_str().unwrap()).unwrap()
}

/// One host's trusted state: config file, state directory and, for the remote
/// supplier, its own simulated approval service and credential file.
struct Env {
    config_path: PathBuf,
    config: Arc<HostConfig>,
    approval: Option<ApprovalServer>,
    // Last, so it is removed after the approval service stops.
    _dir: TempDir,
}

impl Env {
    fn new(label: &str, setup: &Setup) -> Env {
        let owned = fresh_dir(label);
        let dir = owned.0.as_path();
        let (approval_json, approval) = match setup.supplier {
            Supplier::Local => (
                format!(r#"{{"local": {{"maxAutoApproveCents": {APPROVAL_LIMIT}}}}}"#),
                None,
            ),
            Supplier::Remote => {
                let policy = ApprovalPolicy {
                    max_auto_approve_cents: APPROVAL_LIMIT,
                };
                let server = ApprovalServer::spawn(
                    policy,
                    CREDENTIAL.to_owned(),
                    setup.behavior,
                    Limits::default(),
                    256,
                )
                .unwrap();
                let credential_file = dir.join("approval.credential");
                std::fs::write(&credential_file, setup.credential).unwrap();
                let json = format!(
                    r#"{{"remote": {{"address": "{}", "credentialFile": {}}}}}"#,
                    server.address(),
                    quoted(&credential_file)
                );
                (json, Some(server))
            }
        };
        let config = format!(
            r#"{{
  "stateDir": {state},
  "deadlineMs": {deadline},
  "ioTimeoutMs": 1000,
  "callers": {{
    "{CLERK}": {{"id": "clerk-1", "mayRefund": true}},
    "{MANAGER}": {{"id": "manager-1", "mayRefund": true}},
    "{VIEWER}": {{"id": "viewer-1", "mayRefund": false}}
  }},
  "orders": {{"ord-1": {{"capturedCents": 5000, "recipient": "card-4242"}}}},
  "approval": {approval_json}
}}"#,
            state = quoted(&dir.join("state")),
            deadline = setup.deadline_ms,
        );
        let config_path = dir.join("host.json");
        std::fs::write(&config_path, config).unwrap();
        let config = Arc::new(HostConfig::load(&config_path).unwrap());
        Env {
            config_path,
            config,
            approval,
            _dir: owned,
        }
    }

    /// Another host config over the same state and supplier whose order now
    /// pays `recipient`. Its approvals are counted by `self`.
    fn with_recipient(&self, recipient: &str) -> Env {
        let owned = fresh_dir("moved");
        let text = std::fs::read_to_string(&self.config_path)
            .unwrap()
            .replace("card-4242", recipient);
        let config_path = owned.0.join("host.json");
        std::fs::write(&config_path, text).unwrap();
        let config = Arc::new(HostConfig::load(&config_path).unwrap());
        assert_eq!(config.state_dir, self.config.state_dir);
        Env {
            config_path,
            config,
            approval: None,
            _dir: owned,
        }
    }

    fn effects(&self) -> usize {
        provider_effects(&self.config.state_dir).len()
    }

    fn approvals_seen(&self) -> usize {
        self.approval.as_ref().map_or(0, ApprovalServer::seen)
    }
}

#[derive(Debug)]
struct Outcome {
    problem: Option<String>,
    refund_id: Option<String>,
    recipient: Option<String>,
    duplicate: bool,
}

impl Outcome {
    fn code(&self) -> &str {
        self.problem.as_deref().unwrap_or("ok")
    }
}

fn outcome(body: &[u8]) -> Outcome {
    let value = JsonValue::parse(body.trim_ascii_end()).expect("response is JSON");
    let text = |name: &str| {
        value
            .get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.into_owned())
    };
    Outcome {
        problem: text("problem"),
        refund_id: text("refundId"),
        recipient: text("recipient"),
        duplicate: value
            .get("duplicate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

fn refund(order: &str, amount: u64, key: &str) -> String {
    format!(r#"{{"orderId":"{order}","amountCents":{amount},"idempotencyKey":"{key}"}}"#)
}

fn start_http(wiring: Wiring, obi: &[u8], env: &Env) -> Result<HostHandle, Problem> {
    let service = Arc::new(env.config.service()?);
    match wiring {
        Wiring::Direct => direct::serve_http(obi, service, env.config.clone(), 256),
        Wiring::Reusable => {
            Arc::new(reusable::refund_host(obi, service, env.config.clone())?).serve_http(256)
        }
    }
}

/// Runs a real CLI subprocess with a cleared environment.
fn run_cli(
    wiring: Wiring,
    obi: &Path,
    config: &Path,
    operation: Option<&str>,
    token: Option<&str>,
    input: &[u8],
) -> (Vec<u8>, i32) {
    let program = match wiring {
        Wiring::Direct => env!("CARGO_BIN_EXE_refund-direct"),
        Wiring::Reusable => env!("CARGO_BIN_EXE_refund-reusable"),
    };
    let mut command = Command::new(program);
    command
        .env_clear()
        .arg(obi)
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(operation) = operation {
        command.arg(operation);
    }
    if let Some(token) = token {
        command.env("REFUND_CALLER_TOKEN", token);
    }
    let mut child = command.spawn().expect("spawn CLI");
    // An oversized input may be refused before it is all read.
    let _ = child.stdin.take().unwrap().write_all(input);
    let mut stdout = child.stdout.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("CLI did not finish");
        }
        thread::sleep(Duration::from_millis(5));
    };
    let mut out = Vec::new();
    stdout.read_to_end(&mut out).unwrap();
    (out, status.code().expect("exit code"))
}

struct Target<'a> {
    wiring: Wiring,
    transport: Transport,
    env: &'a Env,
    host: Option<HostHandle>,
}

impl<'a> Target<'a> {
    fn new(wiring: Wiring, transport: Transport, env: &'a Env) -> Self {
        let host = (transport == Transport::Http)
            .then(|| start_http(wiring, &std::fs::read(OBI).unwrap(), env).unwrap());
        Self {
            wiring,
            transport,
            env,
            host,
        }
    }

    fn label(&self) -> String {
        format!(
            "{:?}/{:?}/{}",
            self.wiring,
            self.transport,
            if self.env.approval.is_some() {
                "remote"
            } else {
                "local"
            }
        )
    }

    /// One call; also checks the transport signal matches the shared table.
    fn call(&self, operation: Option<&str>, token: Option<&str>, body: &str) -> Outcome {
        match &self.host {
            Some(host) => {
                let path = format!("/operations/{}", operation.unwrap_or(""));
                let response = plumbing::post(
                    host.address,
                    &path,
                    token,
                    body.as_bytes(),
                    Duration::from_secs(10),
                    64 * 1024,
                )
                .expect("HTTP response");
                let out = outcome(&response.body);
                let expected = match &out.problem {
                    None => 200,
                    Some(code) => plumbing::http_status(code),
                };
                assert_eq!(response.status, expected, "{}", self.label());
                out
            }
            None => {
                let (stdout, code) = run_cli(
                    self.wiring,
                    Path::new(OBI),
                    &self.env.config_path,
                    operation,
                    token,
                    body.as_bytes(),
                );
                let out = outcome(&stdout);
                let expected = match &out.problem {
                    None => 0,
                    Some(code) => plumbing::exit_code(code),
                };
                assert_eq!(code, expected, "{}", self.label());
                out
            }
        }
    }

    /// The caller never sees the response: HTTP drops the connection unread,
    /// the CLI's output is discarded.
    fn call_losing_response(&self, body: &str) {
        match &self.host {
            Some(host) => {
                let mut stream = TcpStream::connect(host.address).unwrap();
                let request = format!(
                    "POST /operations/refundOrder HTTP/1.1\r\nAuthorization: Bearer {CLERK}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(request.as_bytes()).unwrap();
                drop(stream);
                // Retry only once the unseen attempt has made its effect, so the
                // retry cannot be the first attempt.
                let deadline = Instant::now() + Duration::from_secs(5);
                while self.env.effects() == 0 {
                    assert!(
                        Instant::now() < deadline,
                        "{}: lost attempt made no effect",
                        self.label()
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
            None => {
                let _ = self.call(Some("refundOrder"), Some(CLERK), body);
            }
        }
    }

    /// Repeats a call while an earlier attempt still holds the key.
    fn call_until_settled(&self, body: &str) -> Outcome {
        for _ in 0..100 {
            let out = self.call(Some("refundOrder"), Some(CLERK), body);
            if out.code() != "in-progress" {
                return out;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("{}: attempt never settled", self.label());
    }
}

/// Runs `check` for every wiring and transport, each with fresh state.
fn across(
    suppliers: &[Supplier],
    setup: impl Fn(Supplier) -> Setup,
    check: impl Fn(&Target<'_>, &Env),
) {
    for &supplier in suppliers {
        for wiring in WIRINGS {
            for transport in TRANSPORTS {
                let env = Env::new(
                    &format!("{wiring:?}-{transport:?}-{supplier:?}"),
                    &setup(supplier),
                );
                let target = Target::new(wiring, transport, &env);
                check(&target, &env);
            }
        }
    }
}

#[test]
fn lost_response_retry_is_a_duplicate_and_a_changed_repeat_conflicts() {
    across(&BOTH, Setup::new, |target, env| {
        let body = refund("ord-1", 1200, "k1");
        target.call_losing_response(&body);
        let retry = target.call_until_settled(&body);
        assert_eq!(retry.code(), "ok", "{}", target.label());
        assert_eq!(retry.refund_id.as_deref(), Some("rf-k1"));
        assert_eq!(retry.recipient.as_deref(), Some("card-4242"));
        assert!(retry.duplicate, "{}", target.label());
        let changed = target.call(
            Some("refundOrder"),
            Some(CLERK),
            &refund("ord-1", 1300, "k1"),
        );
        assert_eq!(changed.code(), "idempotency-conflict", "{}", target.label());
        assert_eq!(env.effects(), 1, "{}", target.label());
        let expected_approvals = if env.approval.is_some() { 1 } else { 0 };
        assert_eq!(
            env.approvals_seen(),
            expected_approvals,
            "{}",
            target.label()
        );
    });
}

#[test]
fn approval_rejection_makes_no_effect() {
    across(&BOTH, Setup::new, |target, env| {
        for _ in 0..2 {
            let out = target.call(
                Some("refundOrder"),
                Some(CLERK),
                &refund("ord-1", 4000, "k2"),
            );
            assert_eq!(out.code(), "approval-rejected", "{}", target.label());
        }
        assert_eq!(env.effects(), 0);
        // One approval request per caller attempt: the host never retries.
        let expected = if env.approval.is_some() { 2 } else { 0 };
        assert_eq!(env.approvals_seen(), expected, "{}", target.label());
    });
}

#[test]
fn unauthorised_callers_never_reach_approval() {
    across(&BOTH, Setup::new, |target, env| {
        for token in [None, Some(VIEWER), Some("tok-unknown")] {
            let out = target.call(Some("refundOrder"), token, &refund("ord-1", 100, "k3"));
            assert_eq!(out.code(), "unauthorized", "{} {token:?}", target.label());
        }
        assert_eq!(env.effects(), 0);
        assert_eq!(env.approvals_seen(), 0);
    });
}

#[test]
fn request_body_cannot_choose_recipient_or_caller() {
    across(&BOTH, Setup::new, |target, env| {
        let refused = [
            r#"{"orderId":"ord-1","amountCents":100,"idempotencyKey":"k4","recipient":"acct-evil"}"#,
            r#"{"orderId":"ord-1","amountCents":100,"idempotencyKey":"k4","callerId":"admin"}"#,
            r#"{"orderId":"ord-1","orderId":"ord-2","amountCents":100,"idempotencyKey":"k4"}"#,
            r#"{"orderId":"ord-1","amountCents":1.5,"idempotencyKey":"k4"}"#,
            r#"{"orderId":"ord-1","amountCents":100,"idempotencyKey":"../k4"}"#,
            r#"{"orderId":"ord-1","amountCents":100"#,
            "[1]",
        ];
        for body in refused {
            let out = target.call(Some("refundOrder"), Some(CLERK), body);
            assert_eq!(out.code(), "invalid-input", "{} {body}", target.label());
        }
        let unknown = target.call(
            Some("refundOrder"),
            Some(CLERK),
            &refund("ord-404", 100, "k4"),
        );
        assert_eq!(unknown.code(), "unknown-order");
        assert_eq!(env.effects(), 0);
        assert_eq!(env.approvals_seen(), 0);
    });
}

#[test]
fn operation_resolution_errors_match_and_aliases_resolve() {
    across(&[Supplier::Local], Setup::new, |target, env| {
        let body = refund("ord-1", 100, "k5");
        let cases = [
            (None, "missing-operation"),
            (Some("deleteOrder"), "unknown-operation"),
            (Some("approveRefund"), "unimplemented-operation"),
            (Some("example.merchant.refundOrder"), "ok"),
        ];
        for (operation, code) in cases {
            let out = target.call(operation, Some(CLERK), &body);
            assert_eq!(out.code(), code, "{} {operation:?}", target.label());
        }
        assert_eq!(env.effects(), 1);
    });
}

#[test]
fn invalid_obi_and_missing_dependency_are_refused_by_both_designs() {
    let env = Env::new("invalid-obi", &Setup::new(Supplier::Local));
    let valid = std::fs::read_to_string(OBI).unwrap();
    let cases = [
        ("truncated", r#"{"openbindings":"#.to_owned(), "invalid-obi"),
        (
            "no-operations",
            r#"{"openbindings":"0.2.0"}"#.to_owned(),
            "invalid-obi",
        ),
        (
            "version",
            r#"{"openbindings":"9.0.0","operations":{}}"#.to_owned(),
            "invalid-obi",
        ),
        (
            "bad-schema",
            valid.replacen(r#""minimum": 1"#, r#""minimum": "one""#, 1),
            "invalid-obi",
        ),
        (
            "no-dependency",
            valid.replace(r#""refundApproval""#, r#""otherApproval""#),
            "missing-dependency",
        ),
    ];
    let dir = env.config_path.parent().unwrap();
    for (name, text, code) in cases {
        assert_ne!(text, valid, "{name} must change the OBI");
        let path = dir.join(format!("{name}.obi.json"));
        std::fs::write(&path, &text).unwrap();
        for wiring in WIRINGS {
            let body = refund("ord-1", 100, "k6");
            let (stdout, exit) = run_cli(
                wiring,
                &path,
                &env.config_path,
                Some("refundOrder"),
                Some(CLERK),
                body.as_bytes(),
            );
            assert_eq!(
                (outcome(&stdout).code(), exit),
                (code, 2),
                "{wiring:?} CLI {name}"
            );
            match start_http(wiring, text.as_bytes(), &env) {
                Ok(_) => panic!("{wiring:?} HTTP host started with {name}"),
                Err(problem) => assert_eq!(problem.code(), code, "{wiring:?} HTTP {name}"),
            }
        }
    }
    assert_eq!(env.effects(), 0);
}

#[test]
fn concurrent_attempts_with_one_key_make_one_effect() {
    let slow = |supplier| Setup {
        behavior: RemoteBehavior::Delay(Duration::from_millis(150)),
        ..Setup::new(supplier)
    };
    across(&BOTH, slow, |target, env| {
        let body = refund("ord-1", 900, "k7");
        let outcomes: Vec<Outcome> = thread::scope(|scope| {
            let attempts: Vec<_> = (0..6)
                .map(|_| scope.spawn(|| target.call(Some("refundOrder"), Some(CLERK), &body)))
                .collect();
            attempts
                .into_iter()
                .map(|attempt| attempt.join().unwrap())
                .collect()
        });
        let fresh = outcomes
            .iter()
            .filter(|o| o.code() == "ok" && !o.duplicate)
            .count();
        assert_eq!(fresh, 1, "{} {outcomes:?}", target.label());
        for out in &outcomes {
            assert!(
                matches!(out.code(), "ok" | "in-progress"),
                "{} {out:?}",
                target.label()
            );
            if out.code() == "ok" {
                assert_eq!(out.refund_id.as_deref(), Some("rf-k7"));
            }
        }
        assert_eq!(env.effects(), 1, "{}", target.label());
        let expected = if env.approval.is_some() { 1 } else { 0 };
        assert_eq!(env.approvals_seen(), expected, "{}", target.label());
    });
}

#[test]
fn cancellation_before_the_effect_makes_no_effect() {
    // Local approval answers at once, so its host deadline is already spent;
    // remote approval outlasts the deadline.
    let cancelling = |supplier| match supplier {
        Supplier::Local => Setup {
            deadline_ms: 0,
            ..Setup::new(supplier)
        },
        Supplier::Remote => Setup {
            deadline_ms: 150,
            behavior: RemoteBehavior::Delay(Duration::from_millis(600)),
            ..Setup::new(supplier)
        },
    };
    across(&BOTH, cancelling, |target, env| {
        let out = target.call(
            Some("refundOrder"),
            Some(CLERK),
            &refund("ord-1", 500, "k8"),
        );
        assert_eq!(out.code(), "cancelled", "{}", target.label());
        assert_eq!(env.effects(), 0, "{}", target.label());
    });
}

#[test]
fn lost_approval_response_fails_closed_without_fallback() {
    let dropping = |supplier| Setup {
        behavior: RemoteBehavior::DropResponse,
        ..Setup::new(supplier)
    };
    across(&[Supplier::Remote], dropping, |target, env| {
        for attempt in 1..=2 {
            let out = target.call(
                Some("refundOrder"),
                Some(CLERK),
                &refund("ord-1", 500, "k9"),
            );
            assert_eq!(out.code(), "approval-unavailable", "{}", target.label());
            assert_eq!(env.approvals_seen(), attempt, "{}", target.label());
        }
        assert_eq!(env.effects(), 0);
    });
}

#[test]
fn wrong_approval_credential_is_refused_by_the_supplier() {
    let wrong = |supplier| Setup {
        credential: "not-the-credential",
        ..Setup::new(supplier)
    };
    across(&[Supplier::Remote], wrong, |target, env| {
        let out = target.call(
            Some("refundOrder"),
            Some(CLERK),
            &refund("ord-1", 500, "k10"),
        );
        assert_eq!(out.code(), "approval-unavailable", "{}", target.label());
        let server = env.approval.as_ref().unwrap();
        assert_eq!((server.seen(), server.refused()), (0, 1));
        assert_eq!(env.effects(), 0);
    });
}

#[test]
fn native_implementation_runs_in_process_with_the_same_outcomes() {
    let env = Env::new("in-process", &Setup::new(Supplier::Local));
    let service = env.config.service().unwrap();
    let clerk = env.config.caller(Some(CLERK)).unwrap();
    let request = RefundRequest {
        order_id: "ord-1".into(),
        amount_cents: 700,
        idempotency_key: "k11".into(),
    };
    let first = service
        .refund_order(clerk, &request, &Cancel::new())
        .unwrap();
    let expected = Refunded {
        refund_id: "rf-k11".into(),
        order_id: "ord-1".into(),
        amount_cents: 700,
        recipient: "card-4242".into(),
        duplicate: false,
    };
    assert_eq!(first, expected);
    let again = service
        .refund_order(clerk, &request, &Cancel::new())
        .unwrap();
    assert!(again.duplicate);
    let viewer = env.config.caller(Some(VIEWER)).unwrap();
    assert_eq!(
        service.refund_order(viewer, &request, &Cancel::new()),
        Err(Problem::Unauthorized)
    );
    // Design B is also callable in process with bytes, over the same state.
    let obi = std::fs::read(OBI).unwrap();
    let host = reusable::refund_host(
        &obi,
        Arc::new(env.config.service().unwrap()),
        env.config.clone(),
    )
    .unwrap();
    let body = host
        .call(
            Some("refundOrder"),
            Some(CLERK),
            refund("ord-1", 700, "k11").as_bytes(),
        )
        .unwrap();
    assert!(outcome(&body).duplicate);
    assert_eq!(env.effects(), 1);
}

struct CancelsThenApproves;

impl Approver for CancelsThenApproves {
    fn approve(
        &self,
        _: &ApprovalRequest,
        cancel: &Cancel,
    ) -> Result<ApprovalDecision, ApprovalFailure> {
        cancel.cancel();
        Ok(ApprovalDecision::Approved)
    }
}

#[test]
fn cancellation_after_approval_stops_before_the_provider() {
    let owned = fresh_dir("cancel-after-approval");
    let dir = owned.0.as_path();
    let orders = HashMap::from([(
        "ord-1".to_owned(),
        Order {
            captured_cents: 5000,
            recipient: "card-4242".into(),
        },
    )]);
    let caller = Caller {
        id: "clerk-1".into(),
        may_refund: true,
    };
    let request = RefundRequest {
        order_id: "ord-1".into(),
        amount_cents: 500,
        idempotency_key: "k12".into(),
    };
    let cancelling =
        RefundService::new(orders.clone(), Arc::new(CancelsThenApproves), dir).unwrap();
    assert_eq!(
        cancelling.refund_order(&caller, &request, &Cancel::new()),
        Err(Problem::Cancelled)
    );
    assert_eq!(provider_effects(dir).len(), 0);
    // The key was released, so a later caller attempt (not a host replay) can proceed.
    let policy = ApprovalPolicy {
        max_auto_approve_cents: APPROVAL_LIMIT,
    };
    let approving = RefundService::new(orders, Arc::new(LocalApprover::new(policy)), dir).unwrap();
    assert!(
        approving
            .refund_order(&caller, &request, &Cancel::new())
            .is_ok()
    );
    assert_eq!(provider_effects(dir).len(), 1);
}

fn assert_conflict_without_details(out: &Outcome, label: &str) {
    assert_eq!(out.code(), "idempotency-conflict", "{label}");
    assert_eq!((&out.refund_id, &out.recipient), (&None, &None), "{label}");
}

#[test]
fn another_caller_or_a_changed_recipient_conflicts_without_prior_details() {
    across(&BOTH, Setup::new, |target, env| {
        let label = target.label();
        let body = refund("ord-1", 800, "k13");
        let first = target.call(Some("refundOrder"), Some(CLERK), &body);
        assert_eq!((first.code(), first.duplicate), ("ok", false), "{label}");
        // Same key, order and amount, another authorised caller.
        let other = target.call(Some("refundOrder"), Some(MANAGER), &body);
        assert_conflict_without_details(&other, &label);
        // Same key, order, amount and caller, but the configured recipient changed.
        let moved_env = env.with_recipient("card-9999");
        let moved = Target::new(target.wiring, target.transport, &moved_env);
        let out = moved.call(Some("refundOrder"), Some(CLERK), &body);
        assert_conflict_without_details(&out, &label);
        drop(moved);
        // The original caller and recipient still get the original result.
        let again = target.call(Some("refundOrder"), Some(CLERK), &body);
        assert_eq!((again.code(), again.duplicate), ("ok", true), "{label}");
        assert_eq!(again.recipient.as_deref(), Some("card-4242"), "{label}");
        assert_eq!(env.effects(), 1, "{label}");
        let expected = if env.approval.is_some() { 1 } else { 0 };
        assert_eq!(env.approvals_seen(), expected, "{label}");
    });
}

#[test]
fn provider_write_failure_is_effect_unknown_and_the_key_stays_held() {
    across(&BOTH, Setup::new, |target, env| {
        let label = target.label();
        // A directory where the ledger file belongs makes the provider write fail.
        let ledger = env.config.state_dir.join("payments.log");
        std::fs::create_dir_all(&ledger).unwrap();
        let body = refund("ord-1", 600, "k14");
        let failed = target.call(Some("refundOrder"), Some(CLERK), &body);
        assert_eq!(failed.code(), "effect-unknown", "{label}");
        // Simulated recovery: the provider works again, yet the outcome stays
        // unknown, so retries are held and nothing is replayed.
        std::fs::remove_dir(&ledger).unwrap();
        for _ in 0..2 {
            let retry = target.call(Some("refundOrder"), Some(CLERK), &body);
            assert_eq!(retry.code(), "in-progress", "{label}");
        }
        assert_eq!(env.effects(), 0, "{label}");
        let expected = if env.approval.is_some() { 1 } else { 0 };
        assert_eq!(env.approvals_seen(), expected, "{label}");
    });
}

#[test]
fn reusable_host_refuses_duplicate_and_unknown_implementations_at_setup() {
    let env = Env::new("setup", &Setup::new(Supplier::Local));
    let obi = std::fs::read(OBI).unwrap();
    let answering = |name: &str| -> reusable::Implementation {
        let answer = name.as_bytes().to_vec();
        Box::new(move |_: &Caller, _: &JsonValue, _: &Cancel| Ok::<_, Problem>(answer.clone()))
    };
    let refused: [&[&str]; 3] = [
        &["refundOrder", "refundOrder"],
        &["refundOrder", "example.merchant.refundOrder"],
        &["deleteOrder"],
    ];
    for names in refused {
        let implementations = names.iter().map(|name| (*name, answering(name))).collect();
        match reusable::OperationHost::new(&obi, implementations, &[], env.config.clone()) {
            Ok(_) => panic!("{names:?} was accepted"),
            // A setup problem, not a request's unknown-operation.
            Err(problem) => assert_eq!(problem.code(), "host-failure", "{names:?}"),
        }
    }
    // An alias names its operation; requests by key reach that implementation.
    let implementations = vec![("example.merchant.refundOrder", answering("by-alias"))];
    let Ok(host) = reusable::OperationHost::new(&obi, implementations, &[], env.config.clone())
    else {
        panic!("an alias-named implementation was refused");
    };
    assert_eq!(
        host.call(Some("refundOrder"), Some(CLERK), b"{}"),
        Ok(b"by-alias".to_vec())
    );
    assert_eq!(
        host.call(Some("deleteOrder"), Some(CLERK), b"{}"),
        Err(Problem::UnknownOperation)
    );
    assert_eq!(
        host.call(Some("approveRefund"), Some(CLERK), b"{}"),
        Err(Problem::UnimplementedOperation("approveRefund".into()))
    );
}

#[test]
fn keys_are_exact_and_unsafe_recipients_are_refused() {
    let env = Env::new("exact-keys", &Setup::new(Supplier::Local));
    let service = env.config.service().unwrap();
    let clerk = env.config.caller(Some(CLERK)).unwrap();
    let request = |key: &str| RefundRequest {
        order_id: "ord-1".into(),
        amount_cents: 100,
        idempotency_key: key.into(),
    };
    // Keys differing only in case are distinct, even on a case-insensitive filesystem.
    let upper = service
        .refund_order(clerk, &request("Kx"), &Cancel::new())
        .unwrap();
    let lower = service
        .refund_order(clerk, &request("kx"), &Cancel::new())
        .unwrap();
    assert!(!upper.duplicate && !lower.duplicate);
    assert_ne!(upper.refund_id, lower.refund_id);
    assert_eq!(env.effects(), 2);
    let policy = ApprovalPolicy {
        max_auto_approve_cents: APPROVAL_LIMIT,
    };
    for recipient in ["card 4242", "card-4242\nforged 1 card-1", ""] {
        let orders = HashMap::from([(
            "ord-1".to_owned(),
            Order {
                captured_cents: 5000,
                recipient: recipient.into(),
            },
        )]);
        let approver = Arc::new(LocalApprover::new(policy));
        assert!(
            RefundService::new(orders, approver, &env.config.state_dir).is_err(),
            "{recipient:?}"
        );
    }
    assert_eq!(env.effects(), 2);
}

#[test]
fn requests_are_bounded_and_idle_peers_time_out() {
    let obi = std::fs::read(OBI).unwrap();
    for wiring in WIRINGS {
        let env = Env::new("bounded", &Setup::new(Supplier::Local));
        let oversized = format!(r#"{{"pad":"{}"}}"#, "x".repeat(20 * 1024));
        let (stdout, exit) = run_cli(
            wiring,
            Path::new(OBI),
            &env.config_path,
            Some("refundOrder"),
            Some(CLERK),
            oversized.as_bytes(),
        );
        assert_eq!(
            (outcome(&stdout).code(), exit),
            ("request-too-large", 2),
            "{wiring:?}"
        );

        let host = start_http(wiring, &obi, &env).unwrap();
        let mut stream = TcpStream::connect(host.address).unwrap();
        stream
            .write_all(b"POST /operations/refundOrder HTTP/1.1\r\nContent-Length: 1000000\r\n\r\n")
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(response.starts_with(b"HTTP/1.1 413 "), "{wiring:?}");

        // An idle peer is closed once the 1 s io timeout passes.
        let mut idle = TcpStream::connect(host.address).unwrap();
        idle.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let started = Instant::now();
        let read = idle.read(&mut [0u8; 16]).unwrap_or(0);
        assert_eq!(read, 0, "{wiring:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{wiring:?}");
        assert_eq!(env.effects(), 0);
    }
}

#[test]
fn only_loopback_is_used() {
    let env = Env::new("loopback", &Setup::new(Supplier::Remote));
    let obi = std::fs::read(OBI).unwrap();
    for wiring in WIRINGS {
        let host = start_http(wiring, &obi, &env).unwrap();
        assert!(host.address.ip().is_loopback());
    }
    assert!(env.approval.as_ref().unwrap().address().ip().is_loopback());
    let elsewhere: SocketAddr = "192.0.2.1:80".parse().unwrap();
    assert!(RemoteApprover::new(elsewhere, "x".into(), Limits::default()).is_err());
    assert!(plumbing::post(elsewhere, "/", None, b"", Duration::from_millis(10), 16).is_err());
}
