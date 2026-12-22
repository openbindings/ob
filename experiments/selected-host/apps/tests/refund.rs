//! The refund supplier through the externally built host (HOST13): local
//! and remote approval behind one exposure, denial, unavailable and lost
//! approval, cancellation before the effect, effect counts, no token or
//! credential in any output or record, no fallback or replay, and
//! rebinding by changed trusted config only. Remote approval is the
//! reference's simulated service on 127.0.0.1; payments are its simulated
//! ledger. Tokens and the credential are synthetic, in local files.
mod common;

use common::{Run, Scratch, config, contains, entry, invoke, reference, with};
use refund_trial::{
    approval::{ApprovalPolicy, ApprovalServer, RemoteBehavior},
    native::provider_effects,
    plumbing::Limits,
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const CLERK: &str = "tok-ac13-clerk-5e1d";
const MANAGER: &str = "tok-ac13-manager-9b20";
const VIEWER: &str = "tok-ac13-viewer-c4a7";
const STRANGER: &str = "tok-ac13-stranger-0d6e";
const CREDENTIAL: &str = "cred-ac13-approval-31f8";
const WRONG: &str = "cred-ac13-wrong-77aa";
const SECRETS: [&str; 6] = [CLERK, MANAGER, VIEWER, STRANGER, CREDENTIAL, WRONG];
const APPROVAL_LIMIT: u64 = 3000;
const EXPOSURE: &str = "refund";

fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_refund13"))
}

fn server(behavior: RemoteBehavior) -> ApprovalServer {
    let policy = ApprovalPolicy {
        max_auto_approve_cents: APPROVAL_LIMIT,
    };
    ApprovalServer::spawn(
        policy,
        CREDENTIAL.to_owned(),
        behavior,
        Limits::default(),
        64,
    )
    .unwrap()
}

/// A loopback address nothing listens on: bound, then released.
fn closed_address() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

enum Approval {
    Local,
    Remote(SocketAddr),
    WrongCredential(SocketAddr),
}

/// One merchant's trusted files in an owned scratch directory: caller token
/// files, approval credential files and the state the effects land in.
struct Merchant {
    obi: PathBuf,
    state: PathBuf,
    dir: Scratch,
}

impl Merchant {
    fn new(label: &str) -> Self {
        let dir = Scratch::new(label);
        for (name, token) in [
            ("clerk.token", CLERK),
            ("manager.token", MANAGER),
            ("viewer.token", VIEWER),
            ("stranger.token", STRANGER),
        ] {
            dir.write(name, format!("{token}\n"));
        }
        dir.write("approval.credential", CREDENTIAL);
        dir.write("wrong.credential", WRONG);
        Self {
            obi: reference("refund/refund.obi.json"),
            state: dir.path().join("state"),
            dir,
        }
    }

    fn file(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_owned()
    }

    /// The merchant's provider config: state, callers, orders, approval.
    fn provider(&self, name: &str, approval: Approval, deadline_ms: u64, io_ms: u64) -> PathBuf {
        let remote = |address: SocketAddr, credential: &str| json!({ "remote": { "address": address.to_string(), "credentialFile": self.file(credential) } });
        let approval = match approval {
            Approval::Local => json!({ "local": { "maxAutoApproveCents": APPROVAL_LIMIT } }),
            Approval::Remote(address) => remote(address, "approval.credential"),
            Approval::WrongCredential(address) => remote(address, "wrong.credential"),
        };
        let mut callers = Map::new();
        for (token, id, may_refund) in [
            (CLERK, "clerk-1", true),
            (MANAGER, "manager-1", true),
            (VIEWER, "viewer-1", false),
        ] {
            callers.insert(token.into(), json!({ "id": id, "mayRefund": may_refund }));
        }
        let config = json!({
            "stateDir": self.state.to_str().unwrap(),
            "deadlineMs": deadline_ms,
            "ioTimeoutMs": io_ms,
            "callers": callers,
            "orders": { "ord-1": { "capturedCents": 5000, "recipient": "card-4242" } },
            "approval": approval,
        });
        self.dir
            .write(name, serde_json::to_vec_pretty(&config).unwrap())
    }

    /// One exposure bound to the supplier, acting for the caller whose
    /// token is in `caller`.
    fn binding(&self, exposure: &str, operation: &str, provider: &Path, caller: &str) -> Value {
        let caller = self.file(caller);
        entry(
            exposure,
            operation,
            &program(),
            &[provider.to_str().unwrap(), caller.as_str()],
        )
    }

    fn host(&self, name: &str, entries: &[Value]) -> PathBuf {
        self.dir.write(name, config(entries))
    }

    fn call(&self, host: &Path, exposure: &str, body: &str) -> Run {
        let run = invoke(&self.obi, host, exposure, body.as_bytes());
        for secret in SECRETS {
            assert!(
                !contains(&run.stdout, secret) && !contains(&run.stderr, secret),
                "{secret} in output: {run:?}"
            );
        }
        run
    }

    fn effects(&self) -> usize {
        provider_effects(&self.state).len()
    }

    /// No token or credential is kept with the effects or key records.
    fn assert_state_clean(&self) {
        let mut pending = vec![self.state.clone()];
        while let Some(dir) = pending.pop() {
            for item in fs::read_dir(&dir).unwrap().flatten() {
                let path = item.path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let bytes = fs::read(&path).unwrap();
                for secret in SECRETS {
                    assert!(!contains(&bytes, secret), "{secret} in {}", path.display());
                }
            }
        }
    }
}

fn body(key: &str, amount: u64) -> String {
    format!(r#"{{"orderId":"ord-1","amountCents":{amount},"idempotencyKey":"{key}"}}"#)
}

/// The exit status and problem code of a refusal.
fn problem(run: &Run) -> (Option<i32>, String) {
    let code = run.json()["problem"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    (run.code, code)
}

fn refused(code: i32, problem: &str) -> (Option<i32>, String) {
    (Some(code), problem.to_owned())
}

fn refunded(run: &Run) -> Value {
    assert_eq!(run.code, Some(0), "{run:?}");
    run.json()
}

fn refund(key: &str, amount: u64, duplicate: bool) -> Value {
    json!({
        "refundId": format!("rf-{key}"),
        "orderId": "ord-1",
        "amountCents": amount,
        "recipient": "card-4242",
        "duplicate": duplicate,
    })
}

#[test]
fn local_and_remote_approval_serve_the_same_exposure() {
    let merchant = Merchant::new("swap");
    let remote = server(RemoteBehavior::Decide);
    let local = merchant.provider("local.json", Approval::Local, 5000, 2000);
    let swapped = merchant.provider(
        "remote.json",
        Approval::Remote(remote.address()),
        5000,
        2000,
    );
    let local = merchant.host(
        "host-local.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &local, "clerk.token")],
    );
    let swapped = merchant.host(
        "host-remote.json",
        &[merchant.binding(
            EXPOSURE,
            "example.merchant.refundOrder",
            &swapped,
            "clerk.token",
        )],
    );

    let run = merchant.call(&local, EXPOSURE, &body("k-local", 1200));
    assert_eq!(refunded(&run), refund("k-local", 1200, false));
    assert_eq!((merchant.effects(), remote.seen()), (1, 0));
    let run = merchant.call(&swapped, EXPOSURE, &body("k-remote", 1200));
    assert_eq!(refunded(&run), refund("k-remote", 1200, false));
    assert_eq!((merchant.effects(), remote.seen()), (2, 1));

    // One policy, so the same denial from either supplier, and no effect.
    for (host, seen) in [(&local, 1), (&swapped, 2)] {
        let run = merchant.call(host, EXPOSURE, &body("k-big", 4000));
        assert_eq!(problem(&run), refused(1, "approval-rejected"), "{run:?}");
        assert_eq!((merchant.effects(), remote.seen()), (2, seen));
    }
    merchant.assert_state_clean();
}

#[test]
fn a_lost_response_is_answered_again_not_replayed() {
    let merchant = Merchant::new("lost");
    let remote = server(RemoteBehavior::Decide);
    let local = merchant.provider("local.json", Approval::Local, 5000, 2000);
    let swapped = merchant.provider(
        "remote.json",
        Approval::Remote(remote.address()),
        5000,
        2000,
    );
    let local = merchant.host(
        "host-local.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &local, "clerk.token")],
    );
    let swapped = merchant.host(
        "host-remote.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &swapped, "clerk.token")],
    );

    // The caller loses this answer.
    let lost = merchant.call(&swapped, EXPOSURE, &body("k-1", 1200));
    assert_eq!(lost.code, Some(0), "{lost:?}");
    let retry = merchant.call(&swapped, EXPOSURE, &body("k-1", 1200));
    assert_eq!(refunded(&retry), refund("k-1", 1200, true));
    assert_eq!((merchant.effects(), remote.seen()), (1, 1));
    // Rebound to the local supplier, the key still answers from its record.
    let rebound = merchant.call(&local, EXPOSURE, &body("k-1", 1200));
    assert_eq!(refunded(&rebound), refund("k-1", 1200, true));
    // A changed repeat conflicts and discloses nothing of the first.
    let changed = merchant.call(&swapped, EXPOSURE, &body("k-1", 1300));
    assert_eq!(problem(&changed), refused(1, "idempotency-conflict"));
    assert!(!contains(&changed.stdout, "rf-k-1") && !contains(&changed.stdout, "card-4242"));
    assert_eq!((merchant.effects(), remote.seen()), (1, 1));
    merchant.assert_state_clean();
}

#[test]
fn denials_make_no_effect_and_only_a_permitted_caller_reaches_approval() {
    let merchant = Merchant::new("deny");
    let remote = server(RemoteBehavior::Decide);
    let provider = merchant.provider(
        "remote.json",
        Approval::Remote(remote.address()),
        5000,
        2000,
    );
    let clerk = merchant.host(
        "clerk.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &provider, "clerk.token")],
    );
    for caller in ["viewer.token", "stranger.token"] {
        let host = merchant.host(
            &format!("{caller}.json"),
            &[merchant.binding(EXPOSURE, "refundOrder", &provider, caller)],
        );
        let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
        assert_eq!(
            problem(&run),
            refused(3, "unauthorized"),
            "{caller}: {run:?}"
        );
    }
    // The body cannot choose the caller, recipient or a credential.
    let credential = format!(
        r#"{{"orderId":"ord-1","amountCents":1200,"idempotencyKey":"k-2","callerToken":"{MANAGER}"}}"#
    );
    for bad in [
        r#"{"orderId":"ord-1","amountCents":1200,"idempotencyKey":"k-2","recipient":"card-0000"}"#,
        r#"{"orderId":"ord-1","amountCents":1200,"idempotencyKey":"k-2","callerId":"manager-1"}"#,
        credential.as_str(),
        r#"{"orderId":"ord-1","amountCents":1200"#,
        r#"{"orderId":"ord-1","orderId":"ord-1","amountCents":1200,"idempotencyKey":"k-2"}"#,
        r#"{"orderId":"ord-1","amountCents":12.5,"idempotencyKey":"k-2"}"#,
        "\u{feff}not json",
    ] {
        let run = merchant.call(&clerk, EXPOSURE, bad);
        assert_eq!(problem(&run), refused(1, "invalid-input"), "{bad}: {run:?}");
    }
    let unknown = r#"{"orderId":"ord-9","amountCents":1200,"idempotencyKey":"k-3"}"#;
    let run = merchant.call(&clerk, EXPOSURE, unknown);
    assert_eq!(problem(&run), refused(1, "unknown-order"));
    // Operation names are not exposures.
    for exposure in [
        "refundOrder",
        "example.merchant.refundOrder",
        "approveRefund",
    ] {
        let run = merchant.call(&clerk, exposure, &body("k-4", 1200));
        assert!(run.failed() && run.stdout.is_empty(), "{exposure}: {run:?}");
    }
    assert_eq!((merchant.effects(), remote.seen()), (0, 0));

    let run = merchant.call(&clerk, EXPOSURE, &body("k-5", 4000));
    assert_eq!(problem(&run), refused(1, "approval-rejected"));
    assert_eq!((merchant.effects(), remote.seen()), (0, 1));
}

#[test]
fn unavailable_or_lost_approval_neither_falls_back_nor_retries() {
    let merchant = Merchant::new("unavailable");
    // Nothing listens. The local policy would approve 1200; no fallback to it.
    let nowhere = merchant.provider(
        "nowhere.json",
        Approval::Remote(closed_address()),
        5000,
        1000,
    );
    let host = merchant.host(
        "nowhere-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &nowhere, "clerk.token")],
    );
    let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
    assert_eq!(problem(&run), refused(1, "approval-unavailable"), "{run:?}");
    assert_eq!(merchant.effects(), 0);

    // The supplier decides, then the answer is lost: one request per attempt,
    // and the released key runs afresh.
    let dropping = server(RemoteBehavior::DropResponse);
    let lost = merchant.provider(
        "lost.json",
        Approval::Remote(dropping.address()),
        5000,
        1000,
    );
    let host = merchant.host(
        "lost-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &lost, "clerk.token")],
    );
    for attempt in 1..=2 {
        let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
        assert_eq!(problem(&run), refused(1, "approval-unavailable"), "{run:?}");
        assert_eq!((merchant.effects(), dropping.seen()), (0, attempt));
    }

    // A refused credential is unavailable too, and not retried.
    let strict = server(RemoteBehavior::Decide);
    let wrong = merchant.provider(
        "wrong.json",
        Approval::WrongCredential(strict.address()),
        5000,
        1000,
    );
    let host = merchant.host(
        "wrong-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &wrong, "clerk.token")],
    );
    let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
    assert_eq!(problem(&run), refused(1, "approval-unavailable"), "{run:?}");
    assert_eq!(
        (strict.refused(), strict.seen(), merchant.effects()),
        (1, 0, 0)
    );
    merchant.assert_state_clean();
}

#[test]
fn an_unavailable_or_misconfigured_provider_is_never_dispatched() {
    let merchant = Merchant::new("misconfigured");
    let provider = merchant.provider("local.json", Approval::Local, 5000, 2000);
    let good = merchant.binding(EXPOSURE, "refundOrder", &provider, "clerk.token");
    let program_as = |path: &Path| with(good.clone(), "program", path.to_str().unwrap());
    let configs: Vec<(&str, Vec<Value>)> = vec![
        (
            "missing-program",
            vec![program_as(&merchant.dir.path().join("no-such-provider"))],
        ),
        ("relative-program", vec![program_as(Path::new("refund13"))]),
        ("self-program", vec![program_as(&common::host())]),
        ("unknown-mode", vec![with(good.clone(), "mode", "stream")]),
        (
            "unknown-field",
            vec![with(good.clone(), "env", json!({ "A": "b" }))],
        ),
        (
            "unknown-operation",
            vec![with(good.clone(), "operation", "issueRefund")],
        ),
        (
            "over-ceiling",
            vec![with(good.clone(), "timeoutMs", 30_001)],
        ),
        ("zero-timeout", vec![with(good.clone(), "timeoutMs", 0)]),
        ("duplicate-exposure", vec![good.clone(), good.clone()]),
        (
            "duplicate-operation",
            vec![
                good.clone(),
                with(
                    with(good.clone(), "name", "refund-alias"),
                    "operation",
                    "example.merchant.refundOrder",
                ),
            ],
        ),
        // A bad second entry stops the good first one: the whole config is checked.
        (
            "bad-sibling",
            vec![
                good.clone(),
                with(
                    with(
                        with(good.clone(), "name", "other"),
                        "operation",
                        "approveRefund",
                    ),
                    "mode",
                    "stream",
                ),
            ],
        ),
    ];
    for (label, entries) in configs {
        let host = merchant.host(&format!("{label}.json"), &entries);
        let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
        assert!(run.failed() && run.stdout.is_empty(), "{label}: {run:?}");
        assert_eq!(merchant.effects(), 0, "{label}");
    }
    // A non-conformant OBI dispatches nothing either.
    let good_host = merchant.host("good.json", &[good]);
    let run = invoke(
        &reference("validate/tests/fixtures/nonconformant.obi.json"),
        &good_host,
        EXPOSURE,
        body("k-1", 1200).as_bytes(),
    );
    assert!(run.failed() && run.stdout.is_empty(), "{run:?}");
    assert_eq!(merchant.effects(), 0);
    // The good config alone serves, and the key was never taken.
    let run = merchant.call(&good_host, EXPOSURE, &body("k-1", 1200));
    assert_eq!(refunded(&run), refund("k-1", 1200, false));
    assert_eq!(merchant.effects(), 1);
}

#[test]
fn cancellation_before_the_effect_makes_no_effect() {
    let merchant = Merchant::new("cancel");
    let decide = server(RemoteBehavior::Decide);
    let ready = merchant.provider("ready.json", Approval::Remote(decide.address()), 5000, 2000);
    let ready = merchant.host(
        "ready-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &ready, "clerk.token")],
    );

    // An elapsed deadline cancels before the key is taken or approval asked.
    let elapsed = merchant.provider("elapsed.json", Approval::Remote(decide.address()), 0, 2000);
    let host = merchant.host(
        "elapsed-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &elapsed, "clerk.token")],
    );
    let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
    assert_eq!(problem(&run), refused(1, "cancelled"), "{run:?}");
    assert_eq!((merchant.effects(), decide.seen()), (0, 0));

    // Approval outlasts the deadline: cancelled, the late decision unused.
    let slow = server(RemoteBehavior::Delay(Duration::from_millis(1500)));
    let late = merchant.provider("late.json", Approval::Remote(slow.address()), 300, 2000);
    let host = merchant.host(
        "late-host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &late, "clerk.token")],
    );
    let run = merchant.call(&host, EXPOSURE, &body("k-1", 1200));
    assert_eq!(problem(&run), refused(1, "cancelled"), "{run:?}");
    assert_eq!((merchant.effects(), slow.seen()), (0, 1));

    // Both released the key: it then refunds once.
    let run = merchant.call(&ready, EXPOSURE, &body("k-1", 1200));
    assert_eq!(refunded(&run), refund("k-1", 1200, false));
    assert_eq!((merchant.effects(), decide.seen()), (1, 1));

    // The host's own timeout stops the supplier while approval is pending.
    let stalled = server(RemoteBehavior::Delay(Duration::from_secs(3)));
    let pending = merchant.provider(
        "pending.json",
        Approval::Remote(stalled.address()),
        10_000,
        5000,
    );
    let timed = merchant.host(
        "timed-host.json",
        &[with(
            merchant.binding(EXPOSURE, "refundOrder", &pending, "clerk.token"),
            "timeoutMs",
            500,
        )],
    );
    let run = merchant.call(&timed, EXPOSURE, &body("k-2", 1200));
    assert!(run.failed(), "{run:?}");
    assert_eq!(stalled.seen(), 1, "the supplier had asked for approval");
    // Wait out the delayed decision: a supplier left running would act on it.
    drop(stalled);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(merchant.effects(), 1, "the stopped supplier made an effect");
    // Stopped holding the key, the supplier could not release it: a retry
    // is in progress, never replayed (a reference limit, see README).
    let run = merchant.call(&ready, EXPOSURE, &body("k-2", 1200));
    assert_eq!(problem(&run), refused(1, "in-progress"), "{run:?}");
    assert_eq!((merchant.effects(), decide.seen()), (1, 1));
}

#[test]
fn the_caller_and_the_binding_change_only_with_trusted_config() {
    let merchant = Merchant::new("rebind");
    let provider = merchant.provider("local.json", Approval::Local, 5000, 2000);
    let path = merchant.host(
        "host.json",
        &[merchant.binding(EXPOSURE, "refundOrder", &provider, "clerk.token")],
    );
    let run = merchant.call(&path, EXPOSURE, &body("k-1", 1200));
    assert_eq!(refunded(&run), refund("k-1", 1200, false));

    // The same file now acts for another caller, whom the key's record is not for.
    fs::write(
        &path,
        config(&[merchant.binding(EXPOSURE, "refundOrder", &provider, "manager.token")]),
    )
    .unwrap();
    let run = merchant.call(&path, EXPOSURE, &body("k-1", 1200));
    assert_eq!(problem(&run), refused(1, "idempotency-conflict"));
    let run = merchant.call(&path, EXPOSURE, &body("k-2", 1200));
    assert_eq!(refunded(&run), refund("k-2", 1200, false));
    assert_eq!(merchant.effects(), 2);

    // Renamed: the old exposure is gone.
    fs::write(
        &path,
        config(&[merchant.binding("refund-v2", "refundOrder", &provider, "clerk.token")]),
    )
    .unwrap();
    let run = merchant.call(&path, EXPOSURE, &body("k-3", 1200));
    assert!(run.failed() && run.stdout.is_empty(), "{run:?}");
    assert_eq!(merchant.effects(), 2);
    let run = merchant.call(&path, "refund-v2", &body("k-3", 1200));
    assert_eq!(refunded(&run), refund("k-3", 1200, false));
    assert_eq!(merchant.effects(), 3);
    merchant.assert_state_clean();
}

#[test]
fn input_over_the_host_limit_makes_no_effect() {
    let merchant = Merchant::new("input-limit");
    let provider = merchant.provider("local.json", Approval::Local, 5000, 2000);
    let request = body("k-1", 1200);
    let limited = merchant.host(
        "limited.json",
        &[with(
            merchant.binding(EXPOSURE, "refundOrder", &provider, "clerk.token"),
            "maxInputBytes",
            request.len() as u64 + 4,
        )],
    );
    // A complete request, then padding past the limit.
    let padded = format!("{request}{}", " ".repeat(64));
    let run = merchant.call(&limited, EXPOSURE, &padded);
    assert!(run.failed(), "{run:?}");
    assert_eq!(
        merchant.effects(),
        0,
        "an over-limit invocation reached the effect"
    );
    let run = merchant.call(&limited, EXPOSURE, &request);
    assert_eq!(refunded(&run), refund("k-1", 1200, false));
    assert_eq!(merchant.effects(), 1);
}
