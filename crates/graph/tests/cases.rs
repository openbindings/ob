//! The cases that were written with the candidate text, by its author. Each
//! says what its suppliers do and what a caller must see.
use ob_graph::{
    Calls, Cause, Ending, FAILED, Found, Gives, Graph, Input, KIND, Ledger, Limits, Names, Nest,
    Outcome, Report, Stop, Supplier, Suppliers, Takes, look, run,
};
use openbindings::JsonValue;
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ops::ControlFlow::{self, Break, Continue},
    pin::Pin,
    time::Duration,
};

/// What `ob` does and this crate does not: a source's data, references in a
/// document, the choice of a binding for one node, a context that a caller
/// gives, and input that breaks off. The last three ask for a run for each
/// value, which waits for a decision.
const ELSEWHERE: [&str; 9] = [
    "source-with-data",
    "binding-by-reference",
    "choice-for-each-node",
    "context-through-a-graph",
    "context-for-one-node",
    "input-breaks-off",
    "once-for-each",
    "once-for-each-second-lost",
    "once-for-each-of-the-caller",
];
const FILES: [(&str, &str); 7] = [
    ("approval", include_str!("cases/approval.json")),
    ("failure", include_str!("cases/failure.json")),
    ("nesting", include_str!("cases/nesting.json")),
    ("repetition", include_str!("cases/repetition.json")),
    ("suppliers", include_str!("cases/suppliers.json")),
    ("unread", include_str!("cases/unread.json")),
    ("values", include_str!("cases/values.json")),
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
    effects: RefCell<BTreeMap<String, usize>>,
}
/// A document and the key of a binding in it.
fn place(document: &str, binding: &str) -> String {
    format!("{document}/{binding}")
}
impl Lab<'_> {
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
                if let Some(binding) = choices["operations"][key].as_str() {
                    return Ok(place("main", binding));
                }
                let bindings = main["bindings"].as_object().unwrap();
                let mut of = bindings.iter().filter(|(_, b)| b["operation"] == **key);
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
    fn limits(&self) -> Limits {
        let levels = self.run["host"]["levels"].as_u64().unwrap_or(8);
        Limits {
            nodes: 100,
            levels: usize::try_from(levels).unwrap(),
            calls: 16,
        }
    }
}
impl Suppliers for Lab<'_> {
    async fn find(&self, names: &Names) -> Result<Found, Stop> {
        let place = self.chosen(names)?;
        if self.kind(&place) == KIND {
            let within = |stop: Stop| {
                let why = json!({"cause": stop.cause.word()});
                Stop::undone(Outcome::Refused, Some(exact(&why)))
            };
            return Ok(Found::Graph(
                place.clone(),
                self.graph(&place).map_err(within)?,
            ));
        }
        let (name, supplier) = self.supplier(&place);
        let host = &self.run["host"];
        if let Some(needs) = host["knownMissing"].get(name) {
            return Err(Stop::undone(Outcome::ContextRequired, Some(exact(needs))));
        }
        if self::names(&host["willNotCall"]).any(|not| not == name) {
            return Err(Stop::of(Cause::Host));
        }
        let takes = match supplier["takes"].as_str() {
            Some("one") => Takes::One,
            _ => Takes::NotSaid,
        };
        let gives = match supplier["gives"].as_str() {
            Some("one") => Gives::One,
            Some("each") => Gives::Each,
            Some("many") => Gives::Several,
            _ => Gives::NotSaid,
        };
        Ok(Found::Binding(takes, gives))
    }
}

struct At<'a>(&'a Lab<'a>, &'a Nest);
type Call<'a> = Pin<Box<dyn Future<Output = Result<(), (Ending, Report)>> + 'a>>;
impl At<'_> {
    async fn inner(
        &self,
        nest: &Nest,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let (sender, mut values) = tokio::sync::mpsc::channel(1);
        let (at, ledger) = (At(self.0, nest), Ledger::default());
        let out = async |value| match sender.send(value).await {
            Ok(()) => Continue(()),
            Err(_) => Break(()),
        };
        let mut call: Call<'_> =
            Box::pin(run(nest, &at, 4, &ledger, async || input.next().await, out));
        let ended = loop {
            tokio::select! { biased;
                Some(value) = values.recv() => {
                    if give(value).await.is_break() {
                        return Err(Stop::of(Cause::Host));
                    }
                }
                ended = &mut call => break ended,
            }
        };
        drop(call);
        while let Ok(value) = values.try_recv() {
            let _ = give(value).await;
        }
        ended.map_err(|(ending, report)| match ending {
            Ending::Refused => Stop::undone(Outcome::Refused, Some(report.json())),
            Ending::ContextRequired => Stop::undone(Outcome::ContextRequired, report.challenge()),
            Ending::Failed => Stop {
                outcome: Some(Outcome::Failed),
                identifier: Some(FAILED.into()),
                data: Some(report.json()),
                ..Stop::of(Cause::Call)
            },
        })
    }
}
impl Calls for At<'_> {
    async fn call(
        &self,
        node: usize,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        if let Supplier::Graph(nest) = &self.1.suppliers[node] {
            return self.inner(nest, input, give).await;
        }
        let lab = self.0;
        let place = lab.chosen(&self.1.graph.nodes[node].names)?;
        let (name, supplier) = lab.supplier(&place);
        let call = {
            let mut calls = lab.calls.borrow_mut();
            let calls = calls.entry(name.into()).or_default();
            calls.push(Vec::new());
            calls.len() - 1
        };
        let note = |value: &JsonValue| {
            lab.calls.borrow_mut().get_mut(name).unwrap()[call].push(loose(value));
        };
        if names(&lab.run["late"]).any(|late| late == name) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if supplier["acts"] == "close" {
            let mut got = Vec::new();
            while let Some(value) = input.next().await {
                note(&value);
                got.push(loose(&value));
            }
            let fits = |answer: &&Value| match answer.get("to") {
                None => true,
                Some(to) if answer["anyOrder"] == true => same_in_any_order(list(to), &got),
                Some(to) => list(to) == got,
            };
            let answer = list(&supplier["answers"]).iter().find(fits);
            let answer = answer.unwrap_or_else(|| panic!("{name} has no answer to {got:?}"));
            return lab.answer(name, supplier, answer, &mut give).await;
        }
        while let Some(value) = input.next().await {
            note(&value);
            let got = loose(&value);
            let fits = |answer: &&Value| answer.get("to").is_none_or(|to| *to == got);
            let answer = list(&supplier["answers"]).iter().find(fits);
            let answer = answer.unwrap_or_else(|| panic!("{name} has no answer to {got}"));
            lab.answer(name, supplier, answer, &mut give).await?;
            if supplier["acts"] == "first" {
                break;
            }
        }
        Ok(())
    }
}
impl Lab<'_> {
    async fn answer(
        &self,
        name: &str,
        supplier: &Value,
        answer: &Value,
        give: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        if supplier["effect"] == true && answer["noEffect"] != true {
            *self.effects.borrow_mut().entry(name.into()).or_default() += 1;
        }
        for value in list(&answer["give"]) {
            if give(exact(value)).await.is_break() {
                return Err(Stop::of(Cause::Host));
            }
        }
        match answer["end"].as_str() {
            None | Some("success") => Ok(()),
            Some("never") => std::future::pending().await,
            Some("refused") => Err(Stop::undone(
                Outcome::Refused,
                answer.get("reason").map(exact),
            )),
            Some("contextRequired") => {
                let needs = Some(exact(&answer["description"]));
                Err(Stop::undone(Outcome::ContextRequired, needs))
            }
            Some("failed") => Err(Stop {
                outcome: Some(Outcome::Failed),
                identifier: answer["identifier"].as_str().map(str::to_owned),
                data: answer.get("data").map(exact),
                ..Stop::of(Cause::Call)
            }),
            Some(other) => panic!("an end that this runner does not know: {other}"),
        }
    }
}

/// What a caller saw: the ending, the output and the report.
struct Saw {
    end: &'static str,
    outputs: Vec<Value>,
    report: Option<Report>,
}
async fn play(lab: &Lab<'_>) -> Saw {
    let (mut outputs, ledger) = (Vec::new(), Ledger::default());
    let asked = place("main", lab.run["run"]["binding"].as_str().unwrap());
    let refused = |report: Report| {
        let end = match report.stop.outcome {
            Some(Outcome::ContextRequired) => "contextRequired",
            _ => "refused",
        };
        let (outputs, report) = (Vec::new(), Some(report));
        Saw {
            end,
            outputs,
            report,
        }
    };
    let nest = look(&asked, lab.graph(&asked).unwrap(), lab, lab.limits()).await;
    let nest = match nest {
        Ok(nest) => nest,
        Err(report) => return refused(report),
    };
    let most = lab.run["cancelAfterOutputs"].as_u64();
    let mut input = list(&lab.run["input"]).iter();
    let (calls, mut cancelled) = (At(lab, &nest), false);
    let next = async || input.next().map(exact);
    let out = async |value: JsonValue| {
        outputs.push(loose(&value));
        cancelled = most == Some(outputs.len() as u64);
        if cancelled { Break(()) } else { Continue(()) }
    };
    let ended = run(&nest, &calls, 4, &ledger, next, out).await;
    let (end, report) = match ended {
        _ if cancelled => ("cancelled", None),
        Ok(()) => ("success", None),
        Err((Ending::Refused, report)) => ("refused", Some(report)),
        Err((Ending::ContextRequired, report)) => ("contextRequired", Some(report)),
        Err((Ending::Failed, report)) => ("failed", Some(report)),
    };
    Saw {
        end,
        outputs,
        report,
    }
}

/// Whether the values are those that a case names, which can be in any order,
/// or only the first ones.
fn fits(expected: &Value, got: &[Value]) -> bool {
    match (expected.get("anyOrder"), expected.get("begin")) {
        (Some(all), _) => same_in_any_order(list(all), got),
        (_, Some(begin)) => got.starts_with(list(begin)),
        _ => list(expected) == got,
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
    if let Some(expected) = expect.get("report") {
        let Some(report) = &saw.report else {
            return Some("there was no report".into());
        };
        let (mut expected, mut got) = (expected.clone(), loose(&report.json()));
        for varies in names(&expect["varies"]) {
            for report in [&mut expected, &mut got] {
                if let Some(calls) = report["calls"].as_object_mut() {
                    calls.remove(varies);
                }
            }
        }
        for report in [&mut expected, &mut got] {
            let report = report.as_object_mut().unwrap();
            if report.get("calls").is_some_and(|calls| calls == &json!({})) {
                report.remove("calls");
            }
        }
        if expected != got {
            return Some(format!("the report was {got}"));
        }
    }
    let needs = expect.get("needs")?;
    let Some(challenge) = saw.report.as_ref().and_then(Report::challenge) else {
        return Some("it did not say what it needs".into());
    };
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

#[tokio::test(start_paused = true)]
async fn every_case_ends_as_its_author_wrote() {
    let (mut wrong, mut ran, mut left) = (Vec::new(), 0, Vec::new());
    for (file, text) in FILES {
        for case in list(&parse(text)["cases"]) {
            let id = case["id"].as_str().unwrap();
            if ELSEWHERE.contains(&id) {
                left.push(id.to_owned());
                continue;
            }
            for run in list(&case["runs"]) {
                let lab = Lab {
                    case,
                    run,
                    calls: RefCell::default(),
                    effects: RefCell::default(),
                };
                let saw = tokio::time::timeout(Duration::from_secs(60), play(&lab)).await;
                let saw = saw.unwrap_or_else(|_| panic!("{file}: {id} does not end"));
                let expect = &run["expect"];
                let all = expect
                    .as_array()
                    .map_or(std::slice::from_ref(expect), Vec::as_slice);
                let why: Vec<_> = all.iter().map(|one| differs(one, &saw, &lab)).collect();
                if why.iter().all(Option::is_some) {
                    wrong.push(format!("{file}: {id} {}: {why:?}", run["name"]));
                }
                ran += 1;
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {ran} runs:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    left.sort_unstable();
    let mut elsewhere = ELSEWHERE;
    elsewhere.sort_unstable();
    assert_eq!(left, elsewhere);
    assert!(ran >= 60, "only {ran} runs");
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
        let lab = Lab {
            case: &case,
            run: &run,
            calls: RefCell::default(),
            effects: RefCell::default(),
        };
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
