use ob_graph::*;
use openbindings::JsonValue;
use serde_json::{Value, json};
use std::{cell::RefCell, ops::ControlFlow, time::Duration};
use tokio::{
    sync::{Notify, Semaphore},
    time::sleep,
};

fn graph(shape: &str, mode: &str) -> Graph {
    let mut nodes = json!({"a":{"operation":"x17","inputValueDistribution":mode}});
    let mut edges = vec![json!(["$input", "a"])];
    let mut answer = true;
    match shape {
        "twice" | "twice_rev" | "twice_out" | "same_silent" => {
            nodes["b"] = json!({"operation":"x17","inputValueDistribution":mode});
            edges.push(json!(["$input", "b"]));
            if shape == "twice_rev" {
                edges.reverse();
            }
            if shape == "twice_out" {
                edges.push(json!(["b", "$output"]));
            }
        }
        "record_only" | "record_echo" => {
            nodes["a"]["operation"] = json!("x83");
            answer = shape == "record_echo";
        }
        "nested" | "nested_relay" => nodes["a"]["operation"] = json!(shape),
        "relay" => {
            answer = false;
            nodes["y"] = json!({"operation":"pass"});
            edges.push(json!(["a", "y"]));
            edges.push(json!(["y", "$output"]));
        }
        "silent" | "wired" | "reversed" | "forward" | "quiet" | "per_value" | "unknown_peer" => {
            nodes["b"] = json!({"operation":"x83","inputValueDistribution":if shape=="per_value"{"independent"}else{mode}});
            if matches!(shape, "forward" | "quiet") {
                nodes["x"] = json!({"operation":if shape=="forward"{"pass"}else{"quiet"}});
                edges.push(json!(["$input", "x"]));
                edges.push(json!(["x", "b"]));
            } else {
                edges.push(json!(["$input", "b"]));
            }
            if shape == "reversed" {
                edges.reverse();
            }
            if matches!(shape, "wired" | "reversed") {
                edges.push(json!(["b", "$output"]));
            }
        }
        _ => {}
    }
    if answer {
        edges.push(json!(["a", "$output"]));
    }
    Graph::read(Some(
        JsonValue::parse(json!({"nodes":nodes,"edges":edges}).to_string())
            .unwrap()
            .view(),
    ))
    .unwrap()
}
struct Host {
    shape: &'static str,
    case: &'static str,
    mode: &'static str,
    log: RefCell<Vec<String>>,
    greeted: Notify,
    slots: Semaphore,
}
impl Host {
    fn note(&self, s: impl Into<String>) {
        self.log.borrow_mut().push(s.into());
    }
    async fn serve(
        &self,
        op: &str,
        mut read: impl AsyncFnMut() -> Option<JsonValue>,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) {
        self.note(format!("start:{op}"));
        if op == "x83" {
            self.note("effect:record");
        }
        if self.shape != "same_silent"
            && op == "x17"
            && give(JsonValue::parse("\"ready\"").unwrap())
                .await
                .is_break()
        {
            return;
        }
        while let Some(v) = read().await {
            self.note(format!("in:{op}:{}", v.text()));
            if op == "pass" && give(v).await.is_break() {
                return;
            }
        }
        self.note(format!("close:{op}"));
    }
}
impl Suppliers for Host {
    async fn find(&self, _: &str, node: &Node) -> Result<Found, Stop> {
        let op = node.operation.as_str();
        if op == "nested" || op == "nested_relay" {
            return Ok(Found::Graph(
                "inside".into(),
                graph(if op == "nested" { "plain" } else { "relay" }, self.mode),
            ));
        }
        let takes = match (self.shape, op) {
            ("unary", _) => Takes::One,
            ("unknown", _) | ("unknown_peer", "x83") => Takes::NotSaid,
            _ => Takes::Several,
        };
        let gives = if self.shape == "unknown_out" {
            Gives::NotSaid
        } else {
            Gives::Several
        };
        let block = (self.case == "deny" && op == "x83")
            .then(|| Stop::needs(JsonValue::parse("{}").unwrap()));
        Ok(Found::Binding(takes, gives, block))
    }
}
impl Calls for Host {
    async fn call(
        &self,
        _: &str,
        node: &Node,
        _: &str,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        self.note(format!("site:{}", node.name));
        self.note(format!("dispatch:{}", node.operation));
        let _permit = if self.case == "slot_cancel" && node.operation == "x83" {
            self.note("waiting");
            Some(self.slots.acquire().await.unwrap())
        } else {
            None
        };
        self.note(format!("effect:entry:{}", node.name));
        self.serve(&node.operation, async || input.next().await, give)
            .await;
        Ok(())
    }
}
fn value() -> JsonValue {
    JsonValue::parse("9007199254740993").unwrap()
}
fn emit(h: &Host, end: &str, report: Value) {
    let log = h.log.borrow();
    let first = |s: &str| log.iter().position(|e| e == s);
    let count = |s: &str| log.iter().filter(|e| e.starts_with(s)).count();
    let ready = "out:\"ready\"";
    let starts = count("start:");
    assert_eq!(count("effect:record"), count("start:x83"));
    for stop in ["fault", "cancel"] {
        if let Some(i) = first(stop) {
            assert!(
                log[i + 1..].iter().all(|s| s.starts_with("out:")),
                "{log:?}"
            );
        }
    }
    if matches!(
        h.case,
        "immediate" | "ready_cancel" | "pre_cancel" | "capacity" | "deny"
    ) {
        assert_eq!(starts, 0);
    }
    match h.case {
        "capacity" => {
            assert_eq!(end, "Refused");
            assert_eq!(report["cause"], "host");
            assert!(log.is_empty());
        }
        "deny" => {
            assert_eq!(end, "Admission");
            assert_eq!(report["outcome"], "contextRequired");
            assert!(log.is_empty());
        }
        "slot_cancel" => {
            assert_eq!(end, "Dropped");
            assert_eq!(count("waiting"), 1);
            assert_eq!(count("effect:record"), 0);
        }
        "immediate" | "one_poll" | "later" => {
            assert_eq!(report["cause"], "input");
            assert_eq!(end, if starts > 0 { "Failed" } else { "Refused" });
        }
        "push" if h.shape == "unary" => {
            assert_eq!(end, "Refused");
            assert_eq!(starts, 0);
        }
        "push" => {
            assert_eq!(end, "Complete");
            assert_eq!(count("close:"), starts);
        }
        "cancel" if first(ready).is_some() => {
            assert_eq!(end, "Cancelled");
            assert!(first(ready) < first("cancel"));
        }
        "ready_cancel" | "late_cancel" | "pre_cancel" => assert_eq!(report["cause"], "cancelled"),
        _ => {}
    }
    if !matches!(h.case, "reply" | "push") {
        assert_eq!(count("close:"), 0);
    }
    if h.case == "reply"
        && h.mode != "independent"
        && matches!(
            h.shape,
            "direct"
                | "plain"
                | "nested"
                | "relay"
                | "nested_relay"
                | "twice"
                | "twice_out"
                | "twice_rev"
        )
    {
        assert_eq!(end, "Complete");
        assert!(first(ready).unwrap() < first("reply").unwrap());
        let expected = if h.shape.starts_with("twice") { 2 } else { 1 };
        assert_eq!(count("start:x17"), expected);
        assert_eq!(count("in:x17:9007199254740993"), expected * 2);
        assert_eq!(count("close:x17"), expected);
    }
    if matches!(h.shape, "forward" | "quiet" | "per_value" | "unknown_peer")
        && count("effect:record") > 0
    {
        assert_ne!(h.shape, "quiet");
        assert!(first("reply").unwrap() < first("effect:record").unwrap());
        if h.shape == "forward" {
            assert!(first("in:pass:9007199254740993").unwrap() < first("effect:record").unwrap());
        }
    }
    if h.case == "later" {
        if h.mode == "independent" || matches!(h.shape, "unknown" | "unary" | "unknown_out") {
            assert_eq!(starts, 0);
        }
        if matches!(
            h.shape,
            "silent" | "wired" | "reversed" | "record_only" | "record_echo"
        ) {
            assert_eq!(count("effect:record"), 1);
        }
        if h.shape.starts_with("twice") || h.shape == "same_silent" {
            for site in ["a", "b"] {
                assert_eq!(count(&format!("effect:entry:{site}")), 1);
                assert_eq!(report["calls"][site]["mayHaveActed"], 1);
            }
        }
    }
    println!(
        "OBS {}",
        json!({"shape":h.shape,"mode":h.mode,"case":h.case,"events":h.log.borrow().clone(),"end":end,"report":report})
    );
}
async fn exercise(shape: &'static str, mode: &'static str, case: &'static str) {
    let h = Host {
        shape,
        case,
        mode,
        log: RefCell::default(),
        greeted: Notify::new(),
        slots: Semaphore::new(0),
    };
    if shape == "direct" {
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let reply = async {
            h.greeted.notified().await;
            h.note("reply");
            tx.send(value()).await.unwrap();
            tx.send(value()).await.unwrap();
            drop(tx);
        };
        let supplier = h.serve(
            "x17",
            async || rx.recv().await,
            async |v: JsonValue| {
                h.note(format!("out:{}", v.text()));
                h.greeted.notify_one();
                ControlFlow::Continue(())
            },
        );
        tokio::join!(supplier, reply);
        emit(&h, "Complete", Value::Null);
        return;
    }
    let view = look(
        "entry",
        graph(shape, mode),
        &h,
        Limits {
            nodes: 12,
            levels: 5,
            calls: 16,
        },
    )
    .await;
    let nest = match view {
        Ok(n) => n,
        Err(r) => {
            emit(
                &h,
                "Admission",
                serde_json::from_str(&r.json().text()).unwrap(),
            );
            return;
        }
    };
    let pace = Pace {
        at_once: if case == "capacity" { 1 } else { 6 },
        ahead: 2,
        calls: (16, "calls"),
        time: Some((Duration::from_secs(2), "deadline")),
        patience: Duration::from_millis(20),
        size: (4096, "bytes"),
    };
    let ledger = Ledger::default();
    let mut n = 0;
    let input = async || {
        n += 1;
        if n == 1 {
            h.note("read");
            match case {
                "ready_cancel" => {
                    h.note("cancel");
                    return Err(Stop::of(Cause::Cancelled));
                }
                "late_cancel" => {
                    sleep(Duration::from_millis(5)).await;
                    h.note("cancel");
                    return Err(Stop::of(Cause::Cancelled));
                }
                "reply" => h.greeted.notified().await,
                "push" => sleep(Duration::from_millis(10)).await,
                "cancel" | "pre_cancel" | "slot_cancel" => std::future::pending::<()>().await,
                _ => {
                    if case == "one_poll" {
                        tokio::task::yield_now().await;
                    } else if case != "immediate" {
                        sleep(Duration::from_millis(10)).await;
                    }
                    h.note("fault");
                    return Err(Stop::of(Cause::Input));
                }
            }
        }
        if n <= 2 {
            h.note("reply");
            Ok(Some(value()))
        } else {
            h.note("end");
            Ok(None)
        }
    };
    let output = async |v: JsonValue| {
        h.note(format!("out:{}", v.text()));
        h.greeted.notify_one();
        if case == "cancel" {
            h.note("cancel");
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let work = run(&nest, &h, pace, &ledger, input, output);
    if case == "pre_cancel" || case == "slot_cancel" {
        if case == "pre_cancel" {
            drop(work);
        } else {
            let mut work = Box::pin(work);
            tokio::select! {
             biased;
             done=&mut work=>panic!("unexpected end {done:?}"),
             ()=sleep(Duration::from_millis(30))=>{h.note("cancel");drop(work);}
            }
            h.slots.add_permits(1);
            tokio::task::yield_now().await;
        }
        emit(
            &h,
            "Dropped",
            serde_json::from_str(&ledger.cancelled(&nest).json().text()).unwrap(),
        );
        return;
    }
    match work.await {
        Ok(()) => emit(&h, "Complete", Value::Null),
        Err((end, report)) => emit(
            &h,
            &format!("{end:?}"),
            serde_json::from_str(&report.json().text()).unwrap(),
        ),
    }
}
#[tokio::test(start_paused = true)]
async fn opening() {
    println!();
    exercise("direct", "corresponding", "reply").await;
    for mode in ["corresponding", "shared"] {
        for shape in [
            "plain",
            "relay",
            "nested",
            "nested_relay",
            "record_only",
            "record_echo",
            "silent",
            "wired",
            "reversed",
            "forward",
            "quiet",
            "per_value",
            "unknown_peer",
            "unknown",
            "unknown_out",
            "unary",
            "twice",
            "twice_rev",
            "twice_out",
            "same_silent",
        ] {
            for case in [
                "immediate",
                "one_poll",
                "later",
                "push",
                "reply",
                "cancel",
                "ready_cancel",
                "late_cancel",
            ] {
                exercise(shape, mode, case).await;
            }
        }
        for case in ["deny", "capacity", "slot_cancel", "pre_cancel"] {
            exercise("wired", mode, case).await;
        }
    }
    for case in ["later", "push", "reply", "cancel"] {
        exercise("plain", "independent", case).await;
    }
}
// Append within tests/server_first.rs. No external peer, no wall-clock waits.
#[tokio::test(start_paused = true)]
async fn clean_empty_after_pending_is_not_a_second_opening() {
    for mode in ["corresponding", "shared", "independent"] {
        for shape in ["plain", "nested", "unknown", "unknown_out", "unary"] {
            let host = Host {
                shape,
                mode,
                case: "empty_after_pending",
                log: RefCell::default(),
                greeted: Notify::new(),
                slots: Semaphore::new(0),
            };
            let plan = look(
                "entry",
                graph(shape, mode),
                &host,
                Limits {
                    nodes: 12,
                    levels: 5,
                    calls: 16,
                },
            )
            .await
            .unwrap();
            let due = if mode == "independent" {
                0
            } else if shape == "nested" {
                2
            } else {
                1
            };
            plan.check_calls((due, "total")).unwrap();
            if due > 0 {
                assert!(plan.check_calls((due - 1, "total")).is_err());
            }
            let pace = Pace {
                at_once: 6,
                ahead: 2,
                calls: (due, "total"),
                time: Some((Duration::from_secs(2), "deadline")),
                patience: Duration::from_millis(20),
                size: (4096, "bytes"),
            };
            let early = due > 0 && matches!(shape, "plain" | "nested");
            let read = async || {
                host.note("pending");
                if early {
                    // Never provide data. The caller ends only after the actual greeting.
                    host.greeted.notified().await;
                } else {
                    sleep(Duration::from_millis(10)).await;
                    assert!(!host.log.borrow().iter().any(|s| s.starts_with("start:")));
                }
                host.note("empty");
                Ok(None)
            };
            let send = async |v: JsonValue| {
                assert_eq!(v.text().as_ref(), r#""ready""#);
                host.note("greeting");
                host.greeted.notify_one();
                ControlFlow::Continue(())
            };
            run(&plan, &host, pace, &Ledger::default(), read, send)
                .await
                .unwrap();
            let log = host.log.borrow();
            let count = |marker: &str| log.iter().filter(|s| s.starts_with(marker)).count();
            assert_eq!(count("pending"), 1);
            assert_eq!(count("empty"), 1);
            assert_eq!(count("in:"), 0);
            for marker in ["start:x17", "greeting", "close:x17", "effect:entry:"] {
                assert_eq!(
                    count(marker),
                    usize::from(due > 0),
                    "{mode} {shape} {log:?}"
                );
            }
            if due > 0 {
                let at = |marker: &str| log.iter().position(|s| s == marker).unwrap();
                assert_eq!(at("greeting") < at("empty"), early);
                assert!(at("empty") < at("close:x17"));
            }
        }
    }
}
