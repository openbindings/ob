//! The cases that were written with the candidate text, by its author. Each
//! says what its suppliers do and what a caller must see.
use ob_graph::{
    Calls, Cause, Ending, FAILED, Found, Gives, Graph, Input, KIND, Ledger, Limits, Names, Node,
    Outcome, Pace, Report, Stop, Suppliers, Takes, Tells, look, run,
};
use openbindings::JsonValue;
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::ControlFlow::{self, Break, Continue},
    time::Duration,
};
use tokio::time::Instant;

/// The cases that this crate alone cannot play, in whole or in part, and why.
const ELSEWHERE: [(&str, &str); 14] = [
    ("source-with-data", "ob reads the source"),
    ("source-with-null", "ob reads the source"),
    ("reference-to-a-reference", "ob reads the document"),
    ("reference-that-leads-nowhere", "ob reads the document"),
    (
        "context-of-another-form",
        "no context is taken from a caller",
    ),
    ("binding-by-reference", "ob reads the document"),
    ("choice-for-each-node", "a choice is for an operation"),
    ("choice-for-an-inner-node", "a choice is for an operation"),
    ("an-equal-copy-is-no-circle", "a choice is for one document"),
    (
        "context-through-a-graph",
        "no context is taken from a caller",
    ),
    ("context-for-one-node", "no context is taken from a caller"),
    (
        "supplier-replaced-during-the-run",
        "nothing here can change",
    ),
    (
        "circle-that-no-document-shows",
        "ob counts the runs inside one another",
    ),
    ("takes-no-more", "no supplier of ob says so before its end"),
];
/// Why this run is not played here, if it is not.
fn elsewhere(case: &Value, run: &Value) -> Option<&'static str> {
    let id = case["id"].as_str().unwrap();
    // Of these, only the runs that say something for one node.
    let for_a_node = run.get("context").or(run["choices"].get("nodes"));
    let in_part = id.starts_with("choice-for-") || id.starts_with("context-");
    let (_, why) = ELSEWHERE.iter().find(|(name, _)| *name == id)?;
    (!in_part || for_a_node.is_some()).then_some(why)
}
/// The same for the second set.
fn elsewhere_2(case: &Value, run: &Value) -> Option<&'static str> {
    let mut suppliers = case["suppliers"].as_object().unwrap().values();
    if run["host"]["wholeInput"] == true {
        return Some("a host has no way to tell this runner that the whole input is there");
    }
    if run.get("goneAfterOutputs").is_some() {
        return Some("there is no connection here that can be cut");
    }
    if run.get("during").is_some() {
        return Some("nothing here can change");
    }
    if case["id"] == "a-graph-in-another-document" {
        return Some("every graph here is in one document, and ob lets nobody choose a supplier");
    }
    if case["id"] == "a-binding-that-cannot-be-read-chooses-nothing" {
        return Some("ob reads the document");
    }
    if run.get("context").is_some() {
        return Some("no context is taken from a caller");
    }
    // Its limit is for the whole run, which OG-032 allows. So it plays a run that has
    // to end at the limit, and cannot show that something else goes on beyond it.
    if run["host"].get("waitLimit").is_some() && run["expect"]["end"] == "success" {
        return Some("this runner limits the whole run, and not what waits in it");
    }
    let says = suppliers.any(|supplier| supplier["saysNoMore"] == true);
    says.then_some("no supplier of ob says so before its end")
}
/// How many runs that leaves: of the cases that rest on no open question, and on
/// the one that is left.
const RUNS: [usize; 2] = [121, 29];
/// Of the second set, whatever its cases rest on.
const RUNS_2: usize = 101;
const FILES: [(&str, &str); 10] = [
    ("approval", include_str!("cases/approval.json")),
    ("each", include_str!("cases/each.json")),
    ("facts", include_str!("cases/facts.json")),
    ("failure", include_str!("cases/failure.json")),
    ("nesting", include_str!("cases/nesting.json")),
    ("repetition", include_str!("cases/repetition.json")),
    ("stop", include_str!("cases/stop.json")),
    ("suppliers", include_str!("cases/suppliers.json")),
    ("unread", include_str!("cases/unread.json")),
    ("values", include_str!("cases/values.json")),
];
const FILES_2: [(&str, &str); 8] = [
    ("before", include_str!("cases-2/before.json")),
    ("places", include_str!("cases-2/places.json")),
    ("readers", include_str!("cases-2/readers.json")),
    ("repaired", include_str!("cases-2/repaired.json")),
    ("stopping", include_str!("cases-2/stopping.json")),
    ("unused", include_str!("cases-2/unused.json")),
    ("waiting", include_str!("cases-2/waiting.json")),
    ("within", include_str!("cases-2/within.json")),
];
fn parse(text: &str) -> Value {
    let text = text.replace("openbindings.operation-graph.failed", FAILED);
    serde_json::from_str(&text.replace("openbindings.operation-graph@1", KIND)).unwrap()
}
fn exact(value: &Value) -> JsonValue {
    JsonValue::parse(value.to_string()).unwrap()
}
fn loose(value: &JsonValue) -> Value {
    serde_json::from_str(&value.text()).unwrap()
}
fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
fn names(value: &Value) -> impl Iterator<Item = &str> {
    list(value).iter().filter_map(Value::as_str)
}
fn same_in_any_order(some: &[Value], others: &[Value]) -> bool {
    let sorted = |values: &[Value]| {
        let mut texts: Vec<_> = values.iter().map(Value::to_string).collect();
        texts.sort_unstable();
        texts
    };
    sorted(some) == sorted(others)
}

/// The documents and suppliers of a case, and what one run made of them.
struct Lab<'a> {
    case: &'a Value,
    run: &'a Value,
    calls: RefCell<BTreeMap<String, Vec<Vec<Value>>>>,
    /// How often the service behind each script was asked that refuses sign-ins.
    invocations: RefCell<BTreeMap<String, u64>>,
    effects: RefCell<BTreeMap<String, usize>>,
    /// Whose calls were dropped before their end.
    cancelled: RefCell<Vec<String>>,
    /// How many calls are open, and until when those stay so that were cancelled.
    open: Cell<usize>,
    lingering: RefCell<Vec<Instant>>,
    /// The most that were open at a time.
    most: Cell<usize>,
}
/// An open call. The name is there until it has ended by itself.
struct Open<'a>(&'a Lab<'a>, Option<&'a str>);
impl<'a> Open<'a> {
    fn new(lab: &'a Lab<'a>, name: &'a str) -> Self {
        lab.open.set(lab.open.get() + 1);
        let mut lingering = lab.lingering.borrow_mut();
        lingering.retain(|until| *until > Instant::now());
        let open = lab.open.get() + lingering.len();
        lab.most.set(lab.most.get().max(open));
        Self(lab, Some(name))
    }
}
impl Drop for Open<'_> {
    fn drop(&mut self) {
        let Self(lab, name) = self;
        lab.open.set(lab.open.get() - 1);
        let Some(name) = name else { return };
        lab.cancelled.borrow_mut().push((*name).to_owned());
        if let Some(lingers) = lab.case["suppliers"][*name]["lingers"].as_u64() {
            let until = Instant::now() + Duration::from_millis(lingers);
            lab.lingering.borrow_mut().push(until);
        }
    }
}
/// A document and the key of a binding in it.
fn place(document: &str, binding: &str) -> String {
    format!("{document}/{binding}")
}
impl<'a> Lab<'a> {
    fn new(case: &'a Value, run: &'a Value) -> Self {
        Self {
            case,
            run,
            calls: RefCell::default(),
            invocations: RefCell::default(),
            effects: RefCell::default(),
            cancelled: RefCell::default(),
            open: Cell::default(),
            lingering: RefCell::default(),
            most: Cell::default(),
        }
    }
    fn binding(&self, place: &str) -> &Value {
        let (document, binding) = place.split_once('/').unwrap();
        &self.case["documents"][document]["bindings"][binding]
    }
    fn kind(&self, place: &str) -> &Value {
        let (document, _) = place.split_once('/').unwrap();
        let source = self.binding(place)["source"].as_str().unwrap();
        &self.case["documents"][document]["sources"][source]["kind"]
    }
    fn graph(&self, place: &str) -> Result<Graph, Stop> {
        let data = exact(&self.binding(place)["data"]);
        Graph::read(Some(data.view())).map_err(|_| Stop::of(Cause::Graph))
    }
    /// The binding for what a node names. Every graph here is in "main".
    fn chosen(&self, names: &Names) -> Result<String, Stop> {
        let main = &self.case["documents"]["main"];
        let choices = &self.run["choices"];
        match names {
            Names::Operation(key) => {
                if main["operations"].get(key).is_none() {
                    return Err(Stop::of(Cause::Graph));
                }
                let bindings = main["bindings"].as_object().unwrap();
                let can = &self.run["host"]["canActOn"];
                let choice = choices["operations"][key].as_str();
                let mut of = bindings.iter().filter(|(binding, b)| {
                    let kind = self.kind(&place("main", binding));
                    let can = can.is_null() || kind == KIND || list(can).contains(kind);
                    let chosen = choice.is_none_or(|choice| choice == **binding);
                    can && chosen && b["operation"] == **key
                });
                match (of.next(), of.next()) {
                    (Some((binding, _)), None) => Ok(place("main", binding)),
                    _ => Err(Stop::of(Cause::Supplier)),
                }
            }
            Names::Dependency(key) => {
                let Some(dependency) = main["dependencies"].get(key) else {
                    return Err(Stop::of(Cause::Graph));
                };
                let choice = &choices["dependencies"][key];
                let (Some(document), Some(binding)) =
                    (choice["document"].as_str(), choice["binding"].as_str())
                else {
                    return Err(Stop::of(Cause::Supplier));
                };
                let chosen = place(document, binding);
                let kinds = dependency.get("kinds").map(list);
                match kinds.is_none_or(|kinds| kinds.contains(self.kind(&chosen))) {
                    true => Ok(chosen),
                    false => Err(Stop::of(Cause::Supplier)),
                }
            }
        }
    }
    fn supplier(&self, place: &str) -> (&str, &Value) {
        let name = self.binding(place)["data"].as_str().unwrap();
        (name, &self.case["suppliers"][name])
    }
    fn calls_at_once(&self) -> usize {
        let calls = self.run["host"]["callsAtOnce"].as_u64();
        usize::try_from(calls.unwrap_or(16)).unwrap()
    }
    fn limits(&self) -> Limits {
        let levels = self.run["host"]["levels"].as_u64().unwrap_or(8);
        Limits {
            nodes: 100,
            levels: usize::try_from(levels).unwrap(),
            calls: self.calls_at_once(),
        }
    }
}
impl Suppliers for Lab<'_> {
    async fn find(&self, names: &Names) -> Result<Found, Stop> {
        let place = self.chosen(names)?;
        if self.kind(&place) == KIND {
            let within = |stop: Stop| {
                let why = json!({"cause": stop.cause.word()});
                Stop::refused(Some(exact(&why)))
            };
            let graph = self.graph(&place).map_err(within)?;
            return Ok(Found::Graph(place, graph));
        }
        let (name, supplier) = self.supplier(&place);
        let host = &self.run["host"];
        let needs = host["knownMissing"].get(name);
        let trouble = match self::names(&host["willNotCall"]).any(|not| not == name) {
            true => Some(Stop::of(Cause::Host)),
            false => needs.map(|needs| Stop::needs(exact(needs))),
        };
        let fact = |what| {
            let supplied = host["facts"][name][what].as_str();
            supplier[what].as_str().or(supplied)
        };
        let takes = match fact("takes") {
            Some("one") => Takes::One,
            Some("many") => Takes::Several,
            Some("none") => Takes::Nothing,
            _ => Takes::NotSaid,
        };
        let takes = match supplier["usesInput"] == false {
            true => Takes::Nothing,
            false => takes,
        };
        let gives = match fact("gives") {
            Some("one") => Gives::One,
            Some("each") => Gives::Each,
            Some("many") => Gives::Several,
            _ => Gives::NotSaid,
        };
        Ok(Found::Binding(takes, gives, trouble))
    }
}

impl Calls for Lab<'_> {
    async fn call(
        &self,
        node: &Node,
        _: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let place = self.chosen(&node.names)?;
        let (name, supplier) = self.supplier(&place);
        if names(&self.run["host"]["consentRefusedOnTheWay"]).any(|not| not == name) {
            // A person was asked just now, and it does not begin.
            return Err(Stop::not_begun("nobody allowed it"));
        }
        let mut open = Open::new(self, name);
        let ended = self.play(name, supplier, input, &mut give).await;
        open.1 = None;
        ended
    }
}
impl Lab<'_> {
    async fn play(
        &self,
        name: &str,
        supplier: &Value,
        input: &mut Input,
        give: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let call = {
            let mut calls = self.calls.borrow_mut();
            let calls = calls.entry(name.into()).or_default();
            calls.push(Vec::new());
            calls.len() - 1
        };
        let note = |value: &JsonValue| {
            self.calls.borrow_mut().get_mut(name).unwrap()[call].push(loose(value));
        };
        let act = supplier["acts"].as_str().unwrap();
        let (mut got, mut taken) = (Vec::new(), 0);
        while let Some(value) = input.next().await {
            note(&value);
            got.push(loose(&value));
            if act != "close" {
                let value = got.pop().unwrap();
                self.act(name, supplier, value, give).await?;
                taken += 1;
                if act == "first" {
                    break;
                }
            }
        }
        if act == "close" {
            self.sign_in(name, supplier, &input.tells()).await?;
            self.act(name, supplier, json!(got), give).await?;
            let said = supplier["saysTaken"].as_u64();
            if said.is_some_and(|said| said < got.len() as u64) {
                return Err(Stop::of(Cause::NotTaken));
            }
        }
        if supplier["saysTaken"] == true && act == "first" && taken > 0 {
            // The others are known only once they have come.
            while input.next().await.is_some() {
                taken += 1;
            }
            if taken > 1 {
                return Err(Stop::of(Cause::NotTaken));
            }
        }
        Ok(())
    }
}
impl Lab<'_> {
    /// A script that is late takes a step only when nothing else can happen.
    async fn step(&self, name: &str) {
        let place = names(&self.run["late"]).position(|late| late == name);
        let own = self.case["suppliers"][name]["pauseMs"].as_u64();
        let pause = place.map_or(0, |place| 300 * (place as u64 + 1)) + own.unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    /// Has another sign-in ready each time that the service refuses one, and asks as
    /// often as the run allows.
    async fn sign_in(&self, name: &str, supplier: &Value, tells: &Tells) -> Result<(), Stop> {
        let Some(refuses) = supplier["refusesSignIn"].as_u64() else {
            return Ok(());
        };
        loop {
            self.step(name).await;
            let asked = {
                let mut invocations = self.invocations.borrow_mut();
                let asked = invocations.entry(name.into()).or_default();
                *asked += 1;
                *asked
            };
            if asked > refuses {
                return Ok(());
            }
            if supplier["permitsAnother"] != true {
                return Err(Stop {
                    outcome: Some(Outcome::Failed),
                    ..Stop::of(Cause::Call)
                });
            }
            if !tells.asks_again() {
                return Err(Stop::needs(exact(&json!({"schema": {}}))));
            }
        }
    }
    /// Answers to a value, or to the list of all of them.
    async fn act(
        &self,
        name: &str,
        supplier: &Value,
        mut got: Value,
        give: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        if let Some(needs) = supplier.get("needsContext") {
            return Err(Stop::needs(exact(needs)));
        }
        // What the binding's own data does not hand on, the script does not see.
        for left_out in names(&supplier["leavesOut"]) {
            let values = match &mut got {
                Value::Array(all) => all.as_mut_slice(),
                one => std::slice::from_mut(one),
            };
            for value in values.iter_mut().filter_map(Value::as_object_mut) {
                value.remove(left_out);
            }
        }
        let fits = |answer: &&Value| match answer.get("to") {
            None => true,
            Some(to) if answer["anyOrder"] == true => same_in_any_order(list(to), list(&got)),
            Some(to) => *to == got,
        };
        let answer = list(&supplier["answers"]).iter().find(fits);
        let answer = answer.unwrap_or_else(|| panic!("{name} has no answer to {got}"));
        self.step(name).await;
        if supplier["effect"] == true && answer["noEffect"] != true {
            *self.effects.borrow_mut().entry(name.into()).or_default() += 1;
        }
        let numbers = answer["giveNumbersTo"].as_u64().unwrap_or(0);
        let numbers = (1..=numbers).map(|number| json!(number));
        let same = (answer["giveSame"] == true).then(|| got.clone());
        let given = list(&answer["give"]).iter().cloned();
        for value in given.chain(numbers).chain(same) {
            if give(exact(&value)).await.is_break() {
                return Err(Stop::of(Cause::Host));
            }
            self.step(name).await;
        }
        let (data, reason) = (answer.get("data"), answer.get("reason"));
        let ends = Stop {
            data: data.or(reason).map(exact),
            reason: data.and(reason).map(exact),
            ..Stop::of(Cause::Call)
        };
        match answer["end"].as_str() {
            None | Some("success") => Ok(()),
            Some("never") => std::future::pending().await,
            Some("refused") => Err(Stop {
                outcome: Some(Outcome::Refused),
                no_effect: true,
                ..ends
            }),
            Some("contextRequired") => Err(Stop::needs(exact(&answer["description"]))),
            Some("failed") => Err(Stop {
                outcome: Some(Outcome::Failed),
                identifier: answer["identifier"].as_str().map(str::to_owned),
                no_effect: answer["saysNoEffect"] == true,
                ..ends
            }),
            Some(other) => panic!("an end that this runner does not know: {other}"),
        }
    }
}

/// What a caller saw: the ending, the output and the report.
struct Saw {
    end: &'static str,
    outputs: Vec<Value>,
    report: Option<Box<Report>>,
    /// The nodes that it named before the first call.
    named: Option<Vec<Value>>,
}
async fn play(lab: &Lab<'_>) -> Saw {
    let asked = place("main", lab.run["run"]["binding"].as_str().unwrap());
    let nest = look(&asked, lab.graph(&asked).unwrap(), lab, lab.limits()).await;
    let nest = match nest {
        Ok(nest) => nest,
        Err(report) => {
            let needs = report.challenge().is_some();
            return Saw {
                end: if needs { "contextRequired" } else { "refused" },
                outputs: Vec::new(),
                report: Some(report),
                named: None,
            };
        }
    };
    let named = nest
        .unsaid()
        .iter()
        .map(|it| json!(it.nodes.join("/")))
        .collect();
    let wait = lab.run["host"]["waitAfterStop"].as_u64().unwrap_or(10_000);
    // This runner has the limit that its host gives. Here, that is a short one.
    let own = (lab.run["host"]["timeLimit"] == "own").then_some(3000);
    let host = &lab.run["host"];
    let time = host["timeLimit"]
        .as_u64()
        .or(host["waitLimit"].as_u64())
        .or(own);
    let pace = Pace {
        at_once: lab.calls_at_once(),
        patience: Duration::from_millis(wait),
        // Longer than a case is given, so that one that stands still is seen.
        time: Some((
            Duration::from_millis(time.unwrap_or(100_000_000)),
            "it is late",
        )),
        size: (usize::MAX, "it is too much"),
    };
    let after = |what: &str| lab.run[what].as_u64();
    let (cancels, gone) = (after("cancelAfterOutputs"), after("goneAfterOutputs"));
    let caller = |what: &str| Duration::from_millis(lab.run["caller"][what].as_u64().unwrap_or(0));
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let mut cancel = Some(cancel);
    let breaks_off = lab.run["inputEnd"] == "breaksOff";
    let mut input = list(&lab.run["input"]).iter();
    let (asked, got) = (Cell::new(0), Cell::new(0));
    let next = async || {
        while lab.run["caller"]["waitsForAnswer"] == true && got.get() < asked.get() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        asked.set(asked.get() + 1);
        let next = input.next().map(exact);
        match next.is_none() && breaks_off {
            true => Err(Stop::of(Cause::Input)),
            false => Ok(next),
        }
    };
    let (mut outputs, ledger) = (Vec::new(), Ledger::default());
    let out = async |value: JsonValue| {
        if outputs.is_empty() {
            tokio::time::sleep(caller("beginsAfterMs")).await;
        }
        tokio::time::sleep(caller("pauseMs")).await;
        if lab.run["caller"]["neverReads"] == true {
            std::future::pending::<()>().await;
        }
        outputs.push(loose(&value));
        got.set(outputs.len());
        let given = Some(outputs.len() as u64);
        if given == cancels {
            cancel.take().unwrap().send(()).unwrap();
            std::future::pending::<()>().await;
        }
        if given == gone {
            Break(())
        } else {
            Continue(())
        }
    };
    let ended = tokio::select! { biased;
        Ok(()) = cancelled => Err((Ending::Cancelled, ledger.cancelled(&nest))),
        ended = run(&nest, lab, pace, &ledger, next, out) => ended,
    };
    // A host says that a run has ended once what it cancelled has ended too.
    let last = lab.lingering.borrow().iter().max().copied();
    if let Some(last) = last {
        let patient = Instant::now() + pace.patience;
        tokio::time::sleep_until(last.min(patient)).await;
    }
    let (end, report) = match ended {
        Ok(()) => ("success", None),
        Err((ending, report)) => {
            let end = match ending {
                Ending::Refused => "refused",
                Ending::ContextRequired => "contextRequired",
                Ending::Failed => "failed",
                Ending::Cancelled => "cancelled",
            };
            (end, Some(report))
        }
    };
    Saw {
        end,
        outputs,
        report,
        named: Some(named),
    }
}

/// Whether the values are those that a case names, which can be in any order,
/// or only the first ones.
fn fits(expected: &Value, got: &[Value]) -> bool {
    let number = |what: &str| expected.get(what)?.as_u64();
    let numbers = |to: u64| (1..=to).map(|number| json!(number));
    if let Some(all) = expected.get("anyOrder") {
        same_in_any_order(list(all), got)
    } else if let Some(begin) = expected.get("begin") {
        got.starts_with(list(begin))
    } else if let Some(to) = number("numbersTo") {
        numbers(to).eq(got.iter().cloned())
    } else if let Some(to) = number("beginningOfNumbersTo") {
        got.len() as u64 <= to && numbers(got.len() as u64).eq(got.iter().cloned())
    } else {
        list(expected) == got
    }
}
/// Takes out of a report, and of those in it, what is not compared. The notation of the
/// cases has no `within`. The tests of the rules look at that.
fn comparable(report: &mut Value, varies: &[&str], also: &[&str]) {
    let Some(members) = report.as_object_mut().filter(|it| it.contains_key("cause")) else {
        return;
    };
    for name in also.iter().chain(&["message", "within"]) {
        members.remove(*name);
    }
    if let Some(calls) = members.get_mut("calls").and_then(Value::as_object_mut) {
        calls.retain(|node, _| !varies.contains(&&**node));
    }
    members.retain(|name, value| name != "calls" || *value != json!({}));
    if let Some(data) = members.get_mut("data") {
        comparable(data, &[], &[]);
    }
}
/// Why the run is not as expected.
fn differs(expect: &Value, saw: &Saw, lab: &Lab<'_>) -> Option<String> {
    if expect["end"] != saw.end {
        return Some(format!("it ended {}", saw.end));
    }
    if !fits(&expect["outputs"], &saw.outputs) {
        return Some(format!("the output was {:?}", saw.outputs));
    }
    let maybe: Vec<_> = names(&expect["maybeCalls"]).collect();
    let (calls, none) = (lab.calls.borrow(), Map::new());
    let expected = expect["calls"].as_object().unwrap_or(&none);
    for (name, got) in calls.iter() {
        let right = match expected.get(name) {
            None => maybe.contains(&&**name),
            // Calls of two nodes to one supplier have no order.
            Some(all) => {
                let mut left: Vec<_> = got.iter().collect();
                let found = list(all).iter().all(|call| {
                    let at = left.iter().position(|got| fits(call, got));
                    at.map(|at| left.remove(at)).is_some()
                });
                found && left.is_empty()
            }
        };
        if !right {
            return Some(format!("{name} got {got:?}"));
        }
    }
    if let Some(name) = expected.keys().find(|name| !calls.contains_key(*name)) {
        return Some(format!("{name} was not called"));
    }
    let effects = json!(*lab.effects.borrow());
    if expect["effects"] != effects {
        return Some(format!("the effects were {effects}"));
    }
    if let Some(expected) = expect.get("invocations") {
        let invocations = json!(*lab.invocations.borrow());
        if *expected != invocations {
            return Some(format!("the services were asked {invocations}"));
        }
    }
    if let (Some(expected), Some(named)) = (expect.get("named"), &saw.named)
        && !same_in_any_order(list(expected), named)
    {
        return Some(format!("it named {named:?}"));
    }
    let most = lab.most.get();
    if (expect["openAtMost"].as_u64()).is_some_and(|allowed| most as u64 > allowed) {
        return Some(format!("{most} calls were open together"));
    }
    if lab.open.get() > 0 {
        return Some("a call was still open after the end".into());
    }
    let cancelled = lab.cancelled.borrow();
    if let Some(name) =
        names(&expect["cancelled"]).find(|name| !cancelled.iter().any(|it| it == name))
    {
        return Some(format!("{name} was not cancelled"));
    }
    if let Some(expected) = expect.get("report") {
        let Some(report) = &saw.report else {
            return Some("there was no report".into());
        };
        let varies: Vec<_> = names(&expect["varies"]).collect();
        let also: &[&str] = match expect["nodeMayBeNamed"] == true {
            true => &["node"],
            false => &[],
        };
        let (mut expected, mut got) = (expected.clone(), loose(&report.json()));
        // The kind does not ask for this member. Where a case leaves it out, it can only
        // name nodes that were indeed asked twice.
        if expected.get("askedAgain").is_none()
            && names(&got["askedAgain"]).all(|path| {
                let node = path.rsplit('/').next().unwrap();
                lab.invocations.borrow().get(node).is_some_and(|&n| n == 2)
            })
        {
            got.as_object_mut().unwrap().remove("askedAgain");
        }
        for report in [&mut expected, &mut got] {
            comparable(report, &varies, also);
        }
        if expected != got {
            return Some(format!("the report was {got}"));
        }
    }
    let needs = expect.get("needs")?;
    let report = saw.report.as_ref();
    let got = report.map(|report| loose(&report.json())["needs"].clone());
    if got.as_ref() != Some(needs) {
        return Some(format!("it said that it needs {got:?}"));
    }
    // A caller of ob gets that as a challenge, whose schema leads to the call's own.
    let (challenge, _) = report.and_then(|report| report.challenge()).unwrap();
    let challenge = loose(&challenge);
    let mut schema = &challenge["schema"];
    for node in names(&needs["nodes"]) {
        schema = &schema["properties"]["nodes"]["properties"][node];
    }
    let mut own = schema.clone();
    if let Some(own) = own.as_object_mut() {
        own.remove("$id");
    }
    let right = own == needs["description"]["schema"];
    (!right).then(|| format!("it asked for {challenge}"))
}

/// Whether a case rests on the open question.
fn is_open(case: &Value) -> bool {
    !list(&case["open"]).is_empty()
}
type Elsewhere = fn(&Value, &Value) -> Option<&'static str>;
/// Plays the cases of these files that rest on the open question, those that do
/// not, or all of them, and expects that many runs.
async fn play_those(
    (set, files, elsewhere): (&str, &[(&str, &str)], Elsewhere),
    open: Option<bool>,
    runs: usize,
) {
    let (mut wrong, mut ran) = (Vec::new(), 0);
    for (file, text) in files {
        let all = parse(text);
        for case in list(&all["cases"])
            .iter()
            .filter(|case| open.is_none_or(|open| open == is_open(case)))
        {
            for run in list(&case["runs"]) {
                // One line for each run, which `--show-output` shows.
                let line = format!("{set} | {} | {}", case["id"], run["name"]);
                if let Some(why) = elsewhere(case, run) {
                    println!("{line} | not played | {why}");
                    continue;
                }
                let lab = Lab::new(case, run);
                let name = format!("{file}: {} {}", case["id"], run["name"]);
                ran += 1;
                // The clock is not a real one, and a late script can take hundreds of steps.
                let saw = tokio::time::timeout(Duration::from_secs(3600), play(&lab)).await;
                let Ok(saw) = saw else {
                    println!("{line} | wrong | it does not end");
                    wrong.push(format!("{name} does not end"));
                    continue;
                };
                let expect = &run["expect"];
                let all = expect.as_array();
                let all = all.map_or(std::slice::from_ref(expect), Vec::as_slice);
                let why: Vec<_> = all.iter().map(|one| differs(one, &saw, &lab)).collect();
                let right = why.iter().any(Option::is_none);
                match right {
                    true => println!("{line} | right |"),
                    false => println!("{line} | wrong | {why:?}"),
                }
                if !right {
                    wrong.push(format!("{name}: {why:?}"));
                }
            }
        }
    }
    let count = wrong.len();
    assert!(
        wrong.is_empty(),
        "{count} of {ran} runs:\n{}",
        wrong.join("\n")
    );
    assert_eq!(ran, runs);
}
const FIRST: (&str, &[(&str, &str)], Elsewhere) = ("RUN", &FILES, elsewhere);
#[tokio::test(start_paused = true)]
async fn every_case_of_the_second_set() {
    play_those(("RUN 2", &FILES_2, elsewhere_2), None, RUNS_2).await;
}
#[tokio::test(start_paused = true)]
async fn every_case_that_rests_on_no_open_question() {
    play_those(FIRST, Some(false), RUNS[0]).await;
}
/// When is a node called more than once?
#[tokio::test(start_paused = true)]
async fn every_case_that_depends_on_the_open_question() {
    play_those(FIRST, Some(true), RUNS[1]).await;
}

#[tokio::test]
async fn every_graph_is_valid_or_not_as_its_author_wrote() {
    let file = parse(include_str!("cases/data.json"));
    let mut wrong = Vec::new();
    for graph in list(&file["data"]) {
        let mut document = file["document"].clone();
        document["bindings"]["main"]["data"] = graph["data"].clone();
        let case = json!({
            "documents": {"main": document},
            "suppliers": {"opA": {"takes": "one", "gives": "one"},
                          "opB": {"takes": "one", "gives": "one"}},
        });
        let run = json!({});
        let lab = Lab::new(&case, &run);
        let cause = match lab.graph("main/main") {
            Err(stop) => Some(stop.cause),
            Ok(read) => (look("main/main", read, &lab, lab.limits()).await)
                .err()
                .map(|report| report.stop.cause),
        };
        // Nobody chose a supplier for the dependency, which is no fault of the graph.
        let valid = cause != Some(Cause::Graph);
        if graph["valid"] != valid {
            wrong.push(format!("{}: {}", graph["id"], graph["why"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
