//! The cases that were written with the candidate text, by its author. Each
//! says what its suppliers do and what a caller must see.
use ob_graph::{
    Calls, Cause, Ending, Found, Gives, Graph, Input, KIND, Ledger, Limits, Node, Outcome, Pace,
    Report, Stop, Suppliers, Takes, Tells, look, run,
};
use openbindings::{Document, JsonValue};
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::ControlFlow::{self, Break, Continue},
    rc::Rc,
    time::Duration,
};
use tokio::time::Instant;

/// Neither set currently has omitted runs. Keep the reporting path
/// for hosts that cannot play a future fixture.
fn elsewhere(_: &Value, _: &Value) -> Option<&'static str> {
    None
}
/// Exact numbers of scripted runs in the two sets.
const RUNS: usize = 146;
const RUNS_2: usize = 169;
const FILES: [(&str, &str); 9] = [
    ("approval", include_str!("cases/approval.json")),
    ("facts", include_str!("cases/facts.json")),
    ("failure", include_str!("cases/failure.json")),
    ("nesting", include_str!("cases/nesting.json")),
    ("repetition", include_str!("cases/repetition.json")),
    ("stop", include_str!("cases/stop.json")),
    ("suppliers", include_str!("cases/suppliers.json")),
    ("unread", include_str!("cases/unread.json")),
    ("values", include_str!("cases/values.json")),
];
const FILES_2: [(&str, &str); 9] = [
    ("before", include_str!("cases-2/before.json")),
    ("grouping", include_str!("cases-2/grouping.json")),
    ("places", include_str!("cases-2/places.json")),
    ("readers", include_str!("cases-2/readers.json")),
    ("repaired", include_str!("cases-2/repaired.json")),
    ("stopping", include_str!("cases-2/stopping.json")),
    ("unused", include_str!("cases-2/unused.json")),
    ("waiting", include_str!("cases-2/waiting.json")),
    ("within", include_str!("cases-2/within.json")),
];
fn parse(text: &str) -> Value {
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

/// The script host normally receives the entries directly. For documents with
/// native references, take them from the SDK before choosing among bindings.
/// Never omit an unreadable alternative. Leave kind data and schemas alone.
fn read_entries(original: &Value) -> Option<Value> {
    let mut doc = original.clone();
    let references = ["operations", "bindings", "sources"].iter().any(|&name| {
        doc[name]
            .as_object()
            .is_some_and(|map| map.values().any(|entry| entry.get("$ref").is_some()))
    });
    if references {
        let validation = Document::from_json(exact(original)).validate().ok()?;
        let proof = validation.conformant()?;
        for entry in proof.operations() {
            doc["operations"][entry.key()] = loose(&entry.value().to_owned());
        }
        for entry in proof.bindings().unwrap_or_default() {
            doc["bindings"][entry.key()] = loose(&entry.value().to_owned());
        }
        for entry in proof.sources().unwrap_or_default() {
            doc["sources"][entry.key()] = loose(&entry.value().to_owned());
        }
    }
    Some(doc)
}

/// The documents and suppliers of a case, and what one run made of them.
struct Lab<'a> {
    case: &'a Value,
    // The host keeps documents across requests. Each request takes one
    // snapshot before lookup, including bindings of graphs reached later.
    store: Rc<RefCell<Value>>,
    changed: Cell<bool>,
    clock: Option<Rc<ob_graph::WaitLimit>>,
    documents: BTreeMap<String, Option<Value>>,
    run: &'a Value,
    /// Only the fixtures with explicit node paths use these prefixes.
    prefixes: RefCell<BTreeMap<String, String>>,
    selected: RefCell<BTreeMap<(String, String), String>>,
    calls: RefCell<BTreeMap<String, Vec<Vec<Value>>>>,
    // This script host accepts caller context (OG-042). ob itself does not.
    // Key by graph and receiving node, never by operation or supplier.
    caller_context: RefCell<BTreeMap<String, Value>>,
    got_context: RefCell<BTreeMap<String, Vec<Value>>>,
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
        Self::request(case, run, Rc::new(RefCell::new(case["documents"].clone())))
    }
    fn request(case: &'a Value, run: &'a Value, store: Rc<RefCell<Value>>) -> Self {
        let documents = store
            .borrow()
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, doc)| (name.clone(), read_entries(doc)))
            .collect();
        Self {
            case,
            store,
            changed: Cell::new(false),
            clock: run["host"]["waitLimit"]
                .as_u64()
                .map(|ms| Rc::new(ob_graph::WaitLimit::new(Duration::from_millis(ms)))),
            documents,
            run,
            prefixes: RefCell::default(),
            selected: RefCell::default(),
            calls: RefCell::default(),
            caller_context: RefCell::default(),
            got_context: RefCell::default(),
            invocations: RefCell::default(),
            effects: RefCell::default(),
            cancelled: RefCell::default(),
            open: Cell::default(),
            lingering: RefCell::default(),
            most: Cell::default(),
        }
    }
    fn document(&self, name: &str) -> &Value {
        self.documents[name]
            .as_ref()
            .expect("checked before selection")
    }
    fn binding(&self, place: &str) -> &Value {
        let (document, binding) = place.split_once('/').unwrap();
        &self.document(document)["bindings"][binding]
    }
    fn source(&self, place: &str) -> &Value {
        let (document, _) = place.split_once('/').unwrap();
        let source = self.binding(place)["source"].as_str().unwrap();
        &self.document(document)["sources"][source]
    }
    fn kind(&self, place: &str) -> &Value {
        &self.source(place)["kind"]
    }
    fn graph(&self, place: &str) -> Result<Graph, Stop> {
        let (owner, _) = place.split_once('/').unwrap();
        if self.documents[owner].is_none() || self.source(place).get("data").is_some() {
            return Err(Stop::of(Cause::Graph));
        }
        let data = exact(&self.binding(place)["data"]);
        Graph::read(Some(data.view())).map_err(|_| Stop::of(Cause::Graph))
    }
    /// Validate each level against the selected graph before starting any supplier.
    fn with_context(&self, place: &str, context: Option<&Value>) -> Result<Graph, Stop> {
        let graph = self.graph(place)?;
        if self.run.get("context").is_none() {
            return Ok(graph);
        }
        let nodes = match context {
            None => json!({}),
            Some(value) => {
                let Some(object) = value.as_object().filter(|map| map.len() == 1) else {
                    return Err(Stop::of(Cause::Host));
                };
                let Some(nodes) = object.get("nodes").and_then(Value::as_object) else {
                    return Err(Stop::of(Cause::Host));
                };
                if nodes
                    .keys()
                    .any(|key| !graph.nodes.iter().any(|n| &n.name == key))
                {
                    return Err(Stop::of(Cause::Host));
                }
                Value::Object(nodes.clone())
            }
        };
        // Each context fixture reaches a given graph by only one path.
        // Never let another path inherit these credentials by accident.
        let old = self
            .caller_context
            .borrow_mut()
            .insert(place.to_owned(), nodes);
        assert!(
            old.is_none(),
            "multiple paths to {place} in a context fixture"
        );
        Ok(graph)
    }
    fn supplied(&self, graph: &str, node: &Node) -> Option<Value> {
        self.caller_context
            .borrow()
            .get(graph)?
            .get(&node.name)
            .cloned()
    }
    /// The script host's explicit wiring, as described in each case.
    fn point(&self, graph: &str, node: &Node) -> Option<&'static str> {
        match (self.case["id"].as_str(), graph, node.name.as_str()) {
            (Some("two-dependencies-one-operation"), "main/main", "eu") => Some("euCard"),
            (Some("two-dependencies-one-operation"), "main/main", "us") => Some("usCard"),
            (Some("a-circle-that-the-host-chose"), "main/main", "next")
            | (Some("an-equal-copy-is-no-circle"), "main/main" | "copy/main", "next") => {
                Some("next")
            }
            (Some("a-graph-in-another-document"), "main/main", "fee")
            | (Some("a-graph-in-another-document"), "shop/order", "pay") => Some("bank"),
            (Some("a-graph-in-another-document"), "main/main", "order") => Some("shop"),
            (Some("wired-heartbeat"), "main/main", "notify") => Some("alerts"),
            (Some("nested-charge"), "main/east", "charge") => Some("euCard"),
            (Some("nested-charge"), "main/west", "charge") => Some("usCard"),
            _ => None,
        }
    }
    /// Operation and node choices belong to the document asked for. A
    /// dependency of another document needs its own qualified choice.
    fn chosen(&self, graph: &str, node: &Node, path: &str) -> Result<String, Stop> {
        let key = node.operation.as_str();
        let (owner, _) = graph.split_once('/').unwrap();
        let document = self.document(owner);
        let root = self.run["run"]["document"] == owner;
        let choices = &self.run["choices"];
        if document["operations"].get(key).is_none() {
            return Err(Stop::of(Cause::Graph));
        }
        if let Some(point) = self.point(graph, node) {
            let dependency = &document["dependencies"][point];
            assert_eq!(dependency["operation"], key);
            let point = if root {
                point.to_owned()
            } else {
                format!("{owner}/{point}")
            };
            let choice = &choices["dependencies"][point];
            let (Some(document), Some(binding)) =
                (choice["document"].as_str(), choice["binding"].as_str())
            else {
                return Err(Stop::of(Cause::Supplier));
            };
            if self.documents[document].is_none() {
                return Err(Stop::of(Cause::Supplier));
            }
            let chosen = place(document, binding);
            let kinds = dependency.get("kinds").map(list);
            return match kinds.is_none_or(|kinds| kinds.contains(self.kind(&chosen))) {
                true => Ok(chosen),
                false => Err(Stop::of(Cause::Supplier)),
            };
        }
        let bindings = document["bindings"].as_object().unwrap();
        let can = &self.run["host"]["canActOn"];
        let choice = match (root, choices["nodes"].get(path)) {
            (false, _) => None,
            (true, Some(slot)) => Some(
                slot["operation"]
                    .as_str()
                    .ok_or_else(|| Stop::of(Cause::Supplier))?,
            ),
            (true, None) => choices["operations"][key].as_str(),
        };
        let mut of = bindings.iter().filter(|(binding, b)| {
            let kind = self.kind(&place(owner, binding));
            let can = can.is_null() || kind == KIND || list(can).contains(kind);
            let chosen = choice.is_none_or(|choice| choice == **binding);
            can && chosen && b["operation"] == key
        });
        match (of.next(), of.next()) {
            (Some((binding, _)), None) => Ok(place(owner, binding)),
            _ => Err(Stop::of(Cause::Supplier)),
        }
    }
    fn fact<'b>(&'b self, supplier: &'b Value, name: &str, key: &str) -> Option<&'b str> {
        supplier[key]
            .as_str()
            .or_else(|| self.run["host"]["facts"][name][key].as_str())
    }

    fn supplier(&self, place: &str) -> (&str, &Value) {
        let name = self.binding(place)["data"].as_str().unwrap();
        (name, &self.case["suppliers"][name])
    }
    /// A limit that the host has in this run.
    fn host(&self, what: &str) -> Option<usize> {
        let limit = self.run["host"][what].as_u64();
        limit.map(|limit| usize::try_from(limit).unwrap())
    }
    fn calls_at_once(&self) -> usize {
        self.host("callsAtOnce").unwrap_or(16)
    }
    fn limits(&self) -> Limits {
        Limits {
            nodes: 100,
            levels: self.host("levels").unwrap_or(8),
            calls: self.calls_at_once(),
        }
    }
}
impl Suppliers for Lab<'_> {
    async fn find(&self, graph: &str, node: &Node) -> Result<Found, Stop> {
        let scoped = self.run["choices"].get("nodes").is_some();
        let path = if scoped {
            format!("{}{}", self.prefixes.borrow()[graph], node.name)
        } else {
            String::new()
        };
        let place = self.chosen(graph, node, &path)?;
        self.selected
            .borrow_mut()
            .insert((graph.to_owned(), node.name.clone()), place.clone());
        if self.kind(&place) == KIND {
            // These node-choice fixtures reach each graph by one path.
            // Do not silently conflate paths if a future fixture needs more.
            if scoped {
                let old = self
                    .prefixes
                    .borrow_mut()
                    .insert(place.clone(), format!("{path}/"));
                assert!(old.is_none(), "multiple paths to {place} in node choices");
            }
            let within = |stop: Stop| {
                let why = json!({"cause": stop.cause.word()});
                Stop::refused(Some(exact(&why)))
            };
            let graph = self
                .with_context(&place, self.supplied(graph, node).as_ref())
                .map_err(within)?;
            return Ok(Found::Graph(place, graph));
        }
        let (name, supplier) = self.supplier(&place);
        let host = &self.run["host"];
        let needs = host["knownMissing"].get(name);
        let trouble = match self::names(&host["willNotCall"]).any(|not| not == name) {
            true => Some(Stop::of(Cause::Host)),
            false => needs.map(|needs| Stop::needs(exact(needs))),
        };
        let fact = |what| self.fact(supplier, name, what);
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
    fn wait_limit(&self) -> Option<&Rc<ob_graph::WaitLimit>> {
        self.clock.as_ref()
    }
    async fn call(
        &self,
        graph: &str,
        node: &Node,
        _: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let slot = (graph.to_owned(), node.name.clone());
        let place = self.selected.borrow()[&slot].clone();
        let (name, supplier) = self.supplier(&place);
        if names(&self.run["host"]["consentRefusedOnTheWay"]).any(|not| not == name) {
            // A person was asked just now, and it does not begin.
            return Err(Stop::not_begun("nobody allowed it"));
        }
        let mut open = Open::new(self, name);
        // The document containing the calling graph supplies the stored
        // context, even when the same script executes in another document.
        let (owner, _) = graph.split_once('/').unwrap();
        let stored = self.run["host"]["stored"][owner].get(name);
        let supplied = self.supplied(graph, node);
        assert!(
            supplied.is_none() || stored.is_none(),
            "fixture needs a host choice of context"
        );
        let context = supplied.as_ref().or(stored);
        let ended = self.play(name, supplier, context, input, &mut give).await;
        open.1 = None;
        ended
    }
}
impl Lab<'_> {
    async fn play(
        &self,
        name: &str,
        supplier: &Value,
        context: Option<&Value>,
        input: &mut Input,
        give: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        self.got_context
            .borrow_mut()
            .entry(name.into())
            .or_default()
            .push(context.cloned().unwrap_or(Value::Null));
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
        // A script can answer an occurrence directly, including the only
        // input of an independent call. Time a response once the script
        // actually knows it has all its input. Only a known series can
        // end this wait permanently by showing a beginning.
        let fact = |key| self.fact(supplier, name, key);
        let series = match fact("gives") {
            Some("many") => true,
            Some("each") => fact("takes") == Some("many") && supplier["usesInput"] != false,
            _ => false,
        };
        let mut began = supplier["showsBeginning"] == true;
        let mut respond = async |value: Value, closed: bool| {
            let start = || {
                self.clock
                    .as_ref()
                    .filter(|_| closed)
                    .map(|clock| clock.begin())
            };
            let mut waiting = if series && began { None } else { start() };
            let mut send = async |output| {
                began = true;
                waiting = None;
                let result = give(output).await;
                if !series {
                    waiting = start();
                }
                result
            };
            self.act(name, supplier, context.is_some(), value, &mut send)
                .await
        };
        let (mut got, mut taken) = (Vec::new(), 0);
        while let Some(value) = input.next().await {
            note(&value);
            got.push(loose(&value));
            if act != "close" {
                let value = got.pop().unwrap();
                if supplier["saysNoMore"] == true {
                    input.tells().takes_no_more();
                }
                respond(value, input.is_whole() || supplier["saysNoMore"] == true).await?;
                taken += 1;
                if act == "first" {
                    break;
                }
            }
        }
        if act == "close" {
            self.sign_in(name, supplier, &input.tells()).await?;
            respond(json!(got), true).await?;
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
        has_context: bool,
        mut got: Value,
        give: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        if !has_context && let Some(needs) = supplier.get("needsContext") {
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
        if let Some(target) = answer.get("asksFor") {
            // A new ordinary host request, not a nested graph binding. Count
            // this request towards the limit and include all script effects.
            let remaining = self.host("requestsInside").unwrap();
            if remaining <= 1 {
                return Err(Stop::of(Cause::Call));
            }
            assert_eq!(supplier["acts"], "close");
            let request =
                json!({"run": target, "input": got, "host":{"requestsInside":remaining-1}});
            let child = Lab::request(self.case, &request, self.store.clone());
            let saw = Box::pin(play(&child)).await;
            for (key, calls) in child.calls.into_inner() {
                self.calls
                    .borrow_mut()
                    .entry(key)
                    .or_default()
                    .extend(calls);
            }
            for (key, count) in child.effects.into_inner() {
                *self.effects.borrow_mut().entry(key).or_default() += count;
            }
            return if saw.end == "success" {
                Ok(())
            } else {
                Err(Stop::of(Cause::Call))
            };
        }
        let during = &self.run["during"];
        if during["script"] == name && !self.changed.replace(true) {
            let change = &during["replaceBindingData"];
            let document = change["document"].as_str().unwrap();
            let binding = change["binding"].as_str().unwrap();
            let mut live = self.store.borrow_mut();
            let data = &mut live[document]["bindings"][binding]["data"];
            assert_eq!(*data, self.document(document)["bindings"][binding]["data"]);
            assert_ne!(*data, change["data"]);
            *data = change["data"].clone();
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
/// Execution pattern §5 allows a host to reserve places in advance.
/// In the pattern lab, reserve one live receiver for every unary producer
/// that can send it a series while open, plus a turn for the producer.
/// This is a lower bound for these direct edges. The ordinary runner
/// separately accounts for nested calls, caller input and shared places.
fn reserve_direct_receivers(nest: &ob_graph::Nest, limit: usize) -> Result<(), Box<Report>> {
    use ob_graph::Supplier::Binding;
    let mut kept = std::collections::BTreeSet::new();
    for (index, producer) in nest.graph.nodes.iter().enumerate() {
        if !matches!(nest.suppliers[index], Binding(Takes::One, Gives::Several)) {
            continue;
        }
        for &to in &producer.feeds {
            let receiver = &nest.graph.nodes[to];
            if !receiver.independent() && matches!(nest.suppliers[to], Binding(Takes::Several, _)) {
                kept.insert((to, (!receiver.shared()).then_some(index)));
            }
        }
    }
    if !kept.is_empty() && kept.len() >= limit {
        return Err(Report::refused(Stop::said(
            Cause::Host,
            "no place for a producer after reserving its live receivers",
        )));
    }
    Ok(())
}

/// Without that optional reservation a host can run two series one
/// after the other. The grouping is still one call for each producer.
#[tokio::test(start_paused = true)]
async fn an_ordinary_host_can_serialize_two_live_pairs_in_two_places() {
    let data = parse(include_str!("cases-2/grouping.json"));
    let case = list(&data["cases"])
        .iter()
        .find(|case| case["id"] == "a-place-for-each-producer")
        .unwrap();
    let run = list(&case["runs"])
        .iter()
        .find(|run| run["name"] == "two places")
        .unwrap();
    let lab = Lab::new(case, run);
    let saw = play_with_reservations(&lab, false).await;
    assert_eq!(saw.end, "success");
    let mut groups = lab.calls.borrow()["show"].clone();
    groups.sort_by_key(|values| values.len());
    assert_eq!(json!(groups), json!([[3], [1, 2]]));
    assert!(matches!(saw.outputs.as_slice(), [_, _, _]));
    assert!(lab.most.get() <= 2);
}

async fn play(lab: &Lab<'_>) -> Saw {
    let pattern = lab.run.get("tests").unwrap_or(&lab.case["tests"]) == "pattern";
    play_with_reservations(lab, pattern && lab.host("callsAtOnce").is_some()).await
}

async fn play_with_reservations(lab: &Lab<'_>, reserve: bool) -> Saw {
    let request = &lab.run["run"];
    let asked = place(
        request["document"].as_str().unwrap(),
        request["binding"].as_str().unwrap(),
    );
    lab.prefixes
        .borrow_mut()
        .insert(asked.clone(), String::new());
    let complete = std::cell::OnceCell::new();
    let open;
    let nest = match lab.with_context(&asked, lab.run.get("context")) {
        Ok(graph) if lab.run["host"]["wholeInput"] == true => {
            assert!(lab.run.get("inputEnd").is_none() && lab.run.get("caller").is_none());
            let values = list(&lab.run["input"]).iter().map(exact).collect();
            ob_graph::Complete::prepare(&asked, graph, lab, lab.limits(), values)
                .await
                .map(|plan| complete.get_or_init(|| plan))
                .map(ob_graph::Complete::nest)
        }
        Ok(graph) => match look(&asked, graph, lab, lab.limits()).await {
            Ok(graph) => {
                open = graph;
                Ok(&open)
            }
            Err(report) => Err(report),
        },
        Err(stop) => Err(Report::refused(stop)),
    };
    let nest = nest.and_then(|nest| {
        if reserve {
            reserve_direct_receivers(nest, lab.calls_at_once())?;
        }
        Ok(nest)
    });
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
    let time = host["timeLimit"].as_u64().or(own);
    let pace = Pace {
        at_once: lab.calls_at_once(),
        ahead: 64,
        patience: Duration::from_millis(wait),
        // Longer than a case is given, so that one that stands still is seen.
        time: Some((
            Duration::from_millis(time.unwrap_or(100_000_000)),
            "it is late",
        )),
        size: (usize::MAX, "it is too much"),
        calls: (
            lab.host("callsInAll").unwrap_or(usize::MAX),
            "it is too often",
        ),
    };
    let after = |what: &str| lab.run[what].as_u64();
    let (cancels, gone) = (after("cancelAfterOutputs"), after("goneAfterOutputs"));
    let caller = |what: &str| Duration::from_millis(lab.run["caller"][what].as_u64().unwrap_or(0));
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let mut cancel = Some(cancel);
    // For a silent departure the reader closes its endpoint. Only a failed
    // delivery tells the runner, independently of the explicit cancel signal.
    let mut pipe = gone.map(|_| tokio::sync::mpsc::channel(1));
    let disconnected = Cell::new(false);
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
        if let Some((writer, reader)) = &mut pipe {
            if writer.send(loose(&value)).await.is_err() {
                disconnected.set(true);
                return Break(());
            }
            outputs.push(reader.recv().await.unwrap());
            if Some(outputs.len() as u64) == gone {
                reader.close();
            }
        } else {
            outputs.push(loose(&value));
        }
        got.set(outputs.len());
        let given = Some(outputs.len() as u64);
        if given == cancels {
            cancel.take().unwrap().send(()).unwrap();
            std::future::pending::<()>().await;
        }
        Continue(())
    };
    let execute = async {
        match complete.get() {
            Some(plan) => plan.run(lab, pace, &ledger, out).await,
            None => run(nest, lab, pace, &ledger, next, out).await,
        }
    };
    let ended = tokio::select! { biased;
        Ok(()) = cancelled => Err((Ending::Cancelled, ledger.cancelled(nest))),
        ended = execute => ended,
    };
    assert_eq!(disconnected.get(), gone.is_some());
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
/// Takes out of a report, and of those in it, what is not compared.
fn comparable(report: &mut Value, varies: &[&str], also: &[&str]) {
    let Some(members) = report.as_object_mut().filter(|it| it.contains_key("cause")) else {
        return;
    };
    for name in also.iter().chain(&["message"]) {
        members.remove(*name);
    }
    if let Some(calls) = members.get_mut("calls").and_then(Value::as_object_mut) {
        calls.retain(|node, _| !varies.contains(&&**node));
    }
    if let Some(within) = members.get_mut("within").and_then(Value::as_array_mut) {
        within.retain(|it| !varies.contains(&it["node"].as_str().unwrap()));
        within.sort_by_key(|it| it["node"].to_string());
        for it in within {
            comparable(&mut it["report"], &[], &[]);
        }
    }
    members.retain(|name, value| {
        let empty = *value == json!({}) || *value == json!([]);
        !(empty && matches!(&**name, "calls" | "within"))
    });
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
    let most = |what: &str| expect.get(what).and_then(Value::as_object);
    let too_many = |most: &Map<String, Value>, name: &str, count: usize| {
        most.get(name).and_then(Value::as_u64) < Some(count as u64)
    };
    let calls_at_most = most("callsAtMost");
    for (name, got) in calls.iter() {
        if let Some(most) = calls_at_most {
            if too_many(most, name, got.len()) {
                return Some(format!("{name} was called {} times", got.len()));
            }
            continue;
        }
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
    if let Some(expected) = expect.get("gotContext")
        && *expected != json!(*lab.got_context.borrow())
    {
        return Some("the scripts got different context".into());
    }
    let effects = json!(*lab.effects.borrow());
    let right = match most("effectsAtMost") {
        Some(most) => (lab.effects.borrow().iter()).all(|(name, &had)| !too_many(most, name, had)),
        None => expect["effects"] == effects,
    };
    if !right {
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

type Elsewhere = fn(&Value, &Value) -> Option<&'static str>;
/// Every scripted run counts, including empty-input cases.
async fn play_those((set, files, elsewhere): (&str, &[(&str, &str)], Elsewhere), runs: usize) {
    let (mut wrong, mut ran) = (Vec::new(), 0);
    for (file, text) in files {
        let all = parse(text);
        for case in list(&all["cases"]) {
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
                if right && run.get("during").is_some() {
                    assert!(lab.changed.get(), "{name} did not change the host");
                    // Even when there is no specified second run, check that
                    // a fresh request reads and actually uses the replacement.
                    let after = &run["afterwards"];
                    let input = after.get("input").unwrap_or(&run["input"]);
                    let request = json!({"run": run["run"], "input": input});
                    let next = Lab::request(case, &request, lab.store.clone());
                    let saw = tokio::time::timeout(Duration::from_secs(3600), play(&next))
                        .await
                        .unwrap();
                    let target = run["during"]["replaceBindingData"]["data"]
                        .as_str()
                        .unwrap();
                    assert_eq!(saw.end, "success", "{name}");
                    let change = &run["during"]["replaceBindingData"];
                    let old = lab.document(change["document"].as_str().unwrap())["bindings"]
                        [change["binding"].as_str().unwrap()]["data"]
                        .as_str()
                        .unwrap();
                    assert!(!next.calls.borrow().contains_key(old), "{name}");
                    assert_eq!(
                        next.effects.borrow().get(target),
                        lab.effects.borrow().get(old),
                        "{name}"
                    );
                    assert!(next.effects.borrow().contains_key(target), "{name}");
                    if let Some(expect) = after.get("expect") {
                        assert_eq!(differs(expect, &saw, &next), None, "{name}");
                    }
                }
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
    play_those(("RUN 2", &FILES_2, elsewhere), RUNS_2).await;
}
#[tokio::test(start_paused = true)]
async fn every_case_of_the_first_set() {
    play_those(FIRST, RUNS).await;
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
        let valid = cause != Some(Cause::Graph);
        if graph["valid"] != valid {
            wrong.push(format!("{}: {}", graph["id"], graph["why"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// This host explicitly wires the notify call to alerts. The local
/// alternative and the other consumption point do not fill a missing choice.
#[tokio::test(start_paused = true)]
async fn an_explicit_host_choice_supplies_a_graph_for_independent_notifications() {
    let file = parse(include_str!("cases-2/grouping.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|case| case["id"] == "heartbeat-graph")
        .unwrap()
        .clone();
    case["id"] = json!("wired-heartbeat");
    let main = &mut case["documents"]["main"];
    main["dependencies"] = json!({
        "alerts":{"operation":"sendNotification","kinds":[KIND]},
        "other":{"operation":"sendNotification"}
    });
    main["bindings"]["alternative"] =
        json!({"source":"local","operation":"sendNotification","data":"other"});
    case["suppliers"]["other"] =
        json!({"takes":"one","gives":"one","acts":"close","effect":true,"answers":[]});
    let mut attempt = case["runs"][0].clone();
    attempt["choices"]["dependencies"]["other"] =
        json!({"document":"main","binding":"alternative"});
    {
        let host = Lab::new(&case, &attempt);
        let saw = play(&host).await;
        assert_eq!(saw.end, "refused");
        assert_eq!(saw.report.unwrap().stop.cause, Cause::Supplier);
        assert!(host.calls.borrow().is_empty());
        assert!(host.effects.borrow().is_empty());
    }
    // Even a valid alternative that could be called for the other
    // point is not supported for alerts. No fallback and no early effect.
    attempt["choices"]["dependencies"]["alerts"] =
        json!({"document":"main","binding":"alternative"});
    {
        let host = Lab::new(&case, &attempt);
        let saw = play(&host).await;
        assert_eq!(saw.end, "refused");
        assert_eq!(saw.report.unwrap().stop.cause, Cause::Supplier);
        assert!(host.calls.borrow().is_empty() && host.effects.borrow().is_empty());
    }

    // The executing host supplies alerts for this invocation. It need
    // not supply the other consumption point of the same operation.
    attempt["choices"]["dependencies"] = json!({"alerts":{"document":"main","binding":"notify"}});
    let slot = ("main/main".to_owned(), "notify".to_owned());
    let mut silent = case.clone();
    silent["suppliers"]["heartbeat"]["answers"][0]["give"] = json!([]);
    {
        let host = Lab::new(&silent, &attempt);
        let saw = play(&host).await;
        assert_eq!(saw.end, "success");
        assert_eq!(host.selected.borrow()[&slot], "main/notify");
        assert!(!host.calls.borrow().contains_key("notify"));
        assert!(host.effects.borrow().is_empty());
    }
    let host = Lab::new(&case, &attempt);
    let saw = play(&host).await;
    assert_eq!(host.selected.borrow()[&slot], "main/notify");
    assert_eq!(host.effects.borrow()["notify"], 3);
    assert_eq!(differs(&attempt["expect"], &saw, &host), None);
    // A fresh invocation has no implicit inheritance from that choice.
    let fresh = case["runs"][0].clone();
    let host = Lab::new(&case, &fresh);
    assert_eq!(play(&host).await.end, "refused");
    assert!(host.calls.borrow().is_empty() && host.effects.borrow().is_empty());
}

/// Both leaf nodes have the same name, operation and outermost node.
/// Only their graph binding distinguishes the two preflight choices.
#[tokio::test(start_paused = true)]
async fn nested_calls_with_identical_leaf_names_keep_their_own_selected_suppliers() {
    let file = parse(include_str!("cases/suppliers.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|case| case["id"] == "two-dependencies-one-operation")
        .unwrap()
        .clone();
    case["id"] = json!("nested-charge");
    let main = &mut case["documents"]["main"];
    for key in ["relay", "east", "west"] {
        main["operations"][key] = json!({});
    }
    main["bindings"]["main"]["data"] = json!({
        "nodes":{"common":{"operation":"relay"}},
        "edges":[["$input","common"],["common","$output"]]
    });
    main["bindings"]["relay"] = json!({
        "operation":"relay","source":"graphs","data":{
            "nodes":{"first":{"operation":"east"},"second":{"operation":"west"}},
            "edges":[["$input","first"],["first","second"],["second","$output"]]
        }
    });
    for key in ["east", "west"] {
        main["bindings"][key] = json!({
            "operation":key,"source":"graphs","data":{
                "nodes":{"charge":{"operation":"charge"}},
                "edges":[["$input","charge"],["charge","$output"]]
            }
        });
    }
    let attempt = &case["runs"][0];
    let host = Lab::new(&case, attempt);
    let saw = play(&host).await;
    assert_eq!(differs(&attempt["expect"], &saw, &host), None);
}

/// Check the causes of the preflight refusals separately. Change one field in
/// a copy and observe the resulting supplier calls, outside the corpus tally.
#[tokio::test(start_paused = true)]
async fn document_checks_distinguish_dangling_references_and_present_source_data() {
    use openbindings::{Conformance, RuleStatus};
    fn missing(doc: &Value, pointer: &str) {
        let validation = Document::from_json(exact(doc)).validate().unwrap();
        let report = validation.report();
        assert_eq!(report.conclusion, Conformance::NonConformant);
        assert_eq!(report.rules["OBI-16"], RuleStatus::Violated);
        assert!(
            report.findings.iter().any(|finding| {
                finding.rule == "OBI-16"
                    && finding.code == "missing-target"
                    && finding
                        .location
                        .as_ref()
                        .and_then(|at| at.pointer())
                        .and_then(|p| p.as_str())
                        == Some(pointer)
            }),
            "{pointer}"
        );
        assert!(read_entries(doc).is_none());
    }
    async fn check(case: &Value, expect: Value) {
        let lab = Lab::new(case, &case["runs"][0]);
        let saw = play(&lab).await;
        assert_eq!(differs(&expect, &saw, &lab), None, "{}", case["id"]);
    }
    let fixture = |id: &str| {
        let file = parse(if id == "a-binding-that-cannot-be-read-chooses-nothing" {
            include_str!("cases-2/before.json")
        } else {
            include_str!("cases/suppliers.json")
        });
        list(&file["cases"])
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    let mut alternative = fixture("a-binding-that-cannot-be-read-chooses-nothing");
    let doc = &mut alternative["documents"]["main"];
    missing(doc, "/bindings/bankA/$ref");
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("bankA")
        .unwrap();
    check(&alternative, json!({"end":"success","outputs":["paid by B"],"calls":{"bankB":[["r1"]]},"effects":{"bankB":1}})).await;

    let mut broken = fixture("reference-that-leads-nowhere");
    let doc = &mut broken["documents"]["main"];
    missing(doc, "/operations/archive/$ref");
    doc["operations"]["archive"]["$ref"] = json!("#/x-second");
    check(&broken, json!({"end":"success","outputs":[3],"calls":{"pay":[[1]],"archive":[[2]]},"effects":{"pay":1,"archive":1}})).await;

    let mut chain = fixture("reference-to-a-reference");
    let doc = &mut chain["documents"]["main"];
    assert_eq!(read_entries(doc).unwrap()["operations"]["pay"], json!({}));
    doc.as_object_mut().unwrap().remove("x-second").unwrap();
    missing(doc, "/x-first/$ref");
    check(
        &chain,
        json!({"end":"refused","outputs":[],"calls":{},"effects":{},"report":{"cause":"graph"}}),
    )
    .await;

    let good = fixture("binding-by-reference");
    let doc = &good["documents"]["main"];
    assert_eq!(
        read_entries(doc).unwrap()["bindings"]["pay"],
        doc["x-shared"]["pay"]
    );
    for id in ["source-with-data", "source-with-null"] {
        let mut source = fixture(id);
        source["documents"]["main"]["sources"]["graphs"]
            .as_object_mut()
            .unwrap()
            .remove("data")
            .unwrap();
        check(&source, good["runs"][0]["expect"].clone()).await;
    }
}

/// The fixture itself specifies only a maximum. Check this host actually
/// issues fresh requests and counts the first one, even with a smaller budget.
#[tokio::test(start_paused = true)]
async fn a_service_asking_again_spends_the_request_budget() {
    let file = parse(include_str!("cases/stop.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "circle-that-no-document-shows")
        .unwrap();
    for depth in [1_usize, 2, 4] {
        let mut run = case["runs"][0].clone();
        run["host"]["requestsInside"] = json!(depth);
        let lab = Lab::new(case, &run);
        assert_eq!(play(&lab).await.end, "failed");
        for name in ["pay", "again"] {
            assert_eq!(lab.calls.borrow()[name], vec![vec![json!("r1")]; depth]);
        }
        assert_eq!(lab.effects.borrow()["pay"], depth);
    }
}

/// Constrain this extra run so the second payment cannot start until
/// after the host changed the supplier during the first payment.
#[tokio::test(start_paused = true)]
async fn a_later_payment_also_uses_the_original_supplier() {
    let file = parse(include_str!("cases-2/grouping.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "supplier-replaced-between-two-calls-of-one-node")
        .unwrap();
    let mut run = case["runs"][0].clone();
    run["host"] = json!({"callsAtOnce":1});
    let lab = Lab::new(case, &run);
    let saw = play(&lab).await;
    assert!(lab.changed.get());
    assert_eq!(lab.most.get(), 1);
    assert_eq!(differs(&run["expect"][0], &saw, &lab), None);
}

#[tokio::test(start_paused = true)]
async fn a_closed_plan_cannot_borrow_a_live_caller() {
    let file = parse(include_str!("cases-2/places.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap();
    let row = list(&case["runs"])
        .iter()
        .find(|r| r["host"]["wholeInput"] == true)
        .unwrap();
    let lab = Lab::new(case, row);
    let values = list(&row["input"]).iter().map(exact).collect();
    let plan = ob_graph::Complete::prepare(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
        values,
    )
    .await
    .unwrap();
    let pace = Pace {
        at_once: 1,
        ahead: 1,
        patience: Duration::from_secs(1),
        time: None,
        size: (4096, "bytes"),
        calls: (3, "calls"),
    };
    let (end, report) = run(
        plan.nest(),
        &lab,
        pace,
        &Ledger::default(),
        async || panic!("read replacement input"),
        async |_| panic!("made output"),
    )
    .await
    .unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.cause, Cause::Host);
    let values = vec![
        exact(&json!(0)),
        exact(&json!(0)),
        exact(&json!("too large")),
    ];
    let large = ob_graph::Complete::prepare(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
        values,
    )
    .await
    .unwrap();
    let small = Pace {
        size: (5, "bytes"),
        calls: (10, "calls"),
        ..pace
    };
    let (end, report) = large
        .run(&lab, small, &Ledger::default(), async |_| {
            panic!("made output")
        })
        .await
        .unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.cause, Cause::Host);
    // Lowering a previously sufficient limit cannot grant more places.
    let wide = look(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        Limits {
            calls: 2,
            ..lab.limits()
        },
    )
    .await
    .unwrap();
    let (end, report) = run(
        &wide,
        &lab,
        pace,
        &Ledger::default(),
        async || panic!("read live input"),
        async |_| panic!("made output"),
    )
    .await
    .unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.cause, Cause::Host);
    // A known prefix is still live even when it already has two values.
    let open = ob_graph::look_with_input(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
        2,
    )
    .await
    .unwrap_err();
    assert_eq!(open.stop.cause, Cause::Host);
    assert!(lab.calls.borrow().is_empty() && lab.effects.borrow().is_empty());
}

/// Check the boundary without relying on the fixture's expected result.
/// Here the input closes at once and the supplier takes 1500 ms per step.
#[tokio::test(start_paused = true)]
async fn visible_beginning_ends_only_the_wait_for_a_series() {
    let file = parse(include_str!("cases-2/waiting.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "a-log-that-is-silent-at-first")
        .unwrap();
    for (shows, many, limit, end, elapsed) in [
        (true, true, 500, "success", 3000),
        (false, true, 500, "failed", 500),
        (false, true, 1600, "success", 3000),
        (true, false, 500, "failed", 500),
    ] {
        let mut case = case.clone();
        case["suppliers"]["begun"]["showsBeginning"] = json!(shows);
        case["suppliers"]["begun"]["gives"] = json!(if many { "many" } else { "one" });
        case["runs"][0]["host"]["waitLimit"] = json!(limit);
        let lab = Lab::new(&case, &case["runs"][0]);
        let start = Instant::now();
        let saw = play(&lab).await;
        assert_eq!(saw.end, end, "{shows} {many} {limit}");
        assert!(start.elapsed() >= Duration::from_millis(elapsed));
        assert!(start.elapsed() <= Duration::from_millis(elapsed + 210));
        assert_eq!(saw.outputs.len(), usize::from(end == "success"));
        assert_eq!(lab.cancelled.borrow().len(), usize::from(end == "failed"));
    }
}

#[tokio::test(start_paused = true)]
async fn only_unavoidable_buffering_blocks_a_complete_request() {
    let file = parse(include_str!("cases-2/places.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap();
    let row = &case["runs"][1];
    for (bytes, fits) in [(11, false), (12, true)] {
        let lab = Lab::new(case, row);
        let values = list(&row["input"]).iter().map(exact).collect();
        let plan = ob_graph::Complete::prepare(
            "main/main",
            lab.graph("main/main").unwrap(),
            &lab,
            lab.limits(),
            values,
        )
        .await
        .unwrap();
        let pace = Pace {
            at_once: 1,
            ahead: 1,
            patience: Duration::from_secs(1),
            time: Some((Duration::from_secs(1), "long")),
            size: (bytes, "bytes"),
            calls: (10, "calls"),
        };
        let mut results = vec![];
        let result = plan
            .run(&lab, pace, &Ledger::default(), async |v| {
                results.push(loose(&v));
                Continue(())
            })
            .await;
        if fits {
            result.unwrap();
            assert!(same_in_any_order(&results, &[json!(2), json!("ab")]));
        } else {
            let (end, report) = result.unwrap_err();
            assert_eq!(end, Ending::Refused);
            assert_eq!(report.stop.cause, Cause::Host);
            assert!(results.is_empty() && lab.calls.borrow().is_empty());
        }
    }
}

/// A long-running open series alone is not a timeout. Its first value
/// starts waiting for the next operation 400 ms after the run began.
#[tokio::test(start_paused = true)]
async fn a_value_waits_from_its_arrival_even_when_more_values_arrive() {
    let file = parse(include_str!("cases-2/waiting.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "a-live-stream-in-front-of-one-that-is-not-known")
        .unwrap()
        .clone();
    case["suppliers"]["log"]["pauseMs"] = json!(400);
    case["suppliers"]["log"]["showsBeginning"] = json!(true);
    let row = &case["runs"][0];
    let lab = Lab::new(&case, row);
    let start = Instant::now();
    let seen = play(&lab).await;
    assert_eq!(differs(&row["expect"], &seen, &lab), None);
    assert!(start.elapsed() >= Duration::from_millis(900));
    assert!(start.elapsed() <= Duration::from_millis(1120));
}

#[tokio::test(start_paused = true)]
async fn waiting_for_a_turn_is_bounded_even_without_any_values() {
    let file = parse(include_str!("cases-2/places.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap()
        .clone();
    for name in ["count", "list"] {
        case["suppliers"][name] = json!({"takes":"none","gives":"many","acts":"close","showsBeginning":true,"answers":[{"end":"never"}]});
    }
    let mut row = case["runs"][0].clone();
    row["input"] = json!([]);
    row["host"] = json!({"callsAtOnce":1,"waitLimit":500,"waitAfterStop":200});
    let lab = Lab::new(&case, &row);
    let started = Instant::now();
    let saw = tokio::time::timeout(Duration::from_secs(2), play(&lab))
        .await
        .unwrap();
    assert_eq!(saw.end, "failed");
    assert_eq!(saw.report.unwrap().stop.cause, Cause::Host);
    assert_eq!(lab.calls.borrow().len(), 1);
    assert_eq!(lab.cancelled.borrow().len(), 1);
    assert!(started.elapsed() >= Duration::from_millis(500));
}

#[tokio::test(start_paused = true)]
async fn a_final_delivery_needs_room_even_if_its_receiver_discards_it() {
    let file = parse(include_str!("cases-2/places.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap()
        .clone();
    case["documents"]["main"]["bindings"]["main"]["data"]["edges"] = json!([
        ["$input", "$output"],
        ["$input", "count"],
        ["$input", "list"]
    ]);
    case["suppliers"]["list"]["takes"] = json!("none");
    let lab = Lab::new(&case, &case["runs"][1]);
    let plan = ob_graph::Complete::prepare(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
        vec![exact(&json!(0)); 3],
    )
    .await
    .unwrap();
    let pace = Pace {
        at_once: 1,
        ahead: 1,
        patience: Duration::from_secs(1),
        time: Some((Duration::from_secs(1), "long")),
        size: (3, "bytes"),
        calls: (10, "calls"),
    };
    let (end, report) = plan
        .run(&lab, pace, &Ledger::default(), async |_| {
            panic!("an early output")
        })
        .await
        .unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.cause, Cause::Host);
    assert!(lab.calls.borrow().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_late_poll_does_not_let_a_late_first_value_win() {
    let file = parse(include_str!("cases-2/waiting.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "a-log-that-is-silent-at-first")
        .unwrap()
        .clone();
    case["suppliers"]["silent"]["pauseMs"] = json!(600);
    // OG-053 permits the answer to reach the caller after the stop.
    // A receiver with a free place must not start because of it.
    case["documents"]["main"]["bindings"]["unseen"]["data"] = json!({
        "nodes":{"silent":{"operation":"silent"},"observe":{"operation":"begun","inputValueDistribution":"independent"}},
        "edges":[["$input","silent"],["silent","$output"],["silent","observe"]]
    });
    case["suppliers"]["begun"]["effect"] = json!(true);
    case["runs"][1]["host"]["callsAtOnce"] = json!(2);
    case["runs"][1]["expect"]["outputs"] = json!([1]);
    let row = &case["runs"][1];
    let lab = Lab::new(&case, row);
    let mut run = std::pin::pin!(play(&lab));
    tokio::select! {
        _ = &mut run => panic!("ended before the response"),
        () = tokio::time::sleep(Duration::from_millis(10)) => {}
    }
    assert!(lab.calls.borrow().contains_key("silent"));
    tokio::time::advance(Duration::from_millis(700)).await;
    let saw = run.await;
    assert_eq!(
        saw.report.as_ref().unwrap().stop.message.as_deref(),
        Some("the allowed wait has elapsed")
    );
    assert_eq!(differs(&row["expect"], &saw, &lab), None);
}

#[tokio::test(start_paused = true)]
async fn zero_keeps_the_planned_minimum_for_two_live_readers() {
    let file = parse(include_str!("cases-2/places.json"));
    let case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap();
    let row = &case["runs"][2];
    let lab = Lab::new(case, row);
    let nest = look(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
    )
    .await
    .unwrap();
    let pace = Pace {
        at_once: 0,
        ahead: 1,
        patience: Duration::from_secs(1),
        time: Some((Duration::from_secs(1), "long")),
        size: (1024, "bytes"),
        calls: (10, "calls"),
    };
    let mut input = list(&row["input"]).iter();
    let mut results = vec![];
    run(
        &nest,
        &lab,
        pace,
        &Ledger::default(),
        async || Ok(input.next().map(exact)),
        async |v| {
            results.push(loose(&v));
            Continue(())
        },
    )
    .await
    .unwrap();
    assert!(same_in_any_order(&results, &[json!(2), json!("ab")]));
}

#[tokio::test(start_paused = true)]
async fn a_host_can_supply_the_series_fact() {
    let file = parse(include_str!("cases-2/waiting.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "a-log-that-is-silent-at-first")
        .unwrap()
        .clone();
    case["suppliers"]["begun"]
        .as_object_mut()
        .unwrap()
        .remove("gives");
    case["runs"][0]["host"]["facts"]["begun"]["gives"] = json!("many");
    let row = &case["runs"][0];
    let lab = Lab::new(&case, row);
    let saw = play(&lab).await;
    assert_eq!(differs(&row["expect"], &saw, &lab), None);
}

#[tokio::test(start_paused = true)]
async fn nested_receivers_need_room_before_any_value_escapes() {
    let file = parse(include_str!("cases-2/places.json"));
    let mut case = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "one-place-and-two-that-read-the-caller")
        .unwrap()
        .clone();
    let bindings = &mut case["documents"]["main"]["bindings"];
    bindings["main"]["data"] = json!({
        "nodes":{"nested":{"operation":"list"}},
        "edges":[["$input","$output"],["$input","nested"]]
    });
    bindings["list"] = json!({"operation":"list","source":bindings["main"]["source"],"data":{
        "nodes":{"read":{"operation":"count"}},
        "edges":[["$input","read"],["read","$output"]]
    }});
    case["suppliers"]["count"]["answers"] = json!([{"give":[1]}]);

    // A direct and a nested queue can hold the same inputs concurrently.
    let mut both = case.clone();
    both["documents"]["main"]["bindings"]["main"]["data"] = json!({
        "nodes":{"nested":{"operation":"list"},"direct":{"operation":"count"}},
        "edges":[["$input","$output"],["$input","direct"],["$input","nested"]]
    });
    let mut fork = both.clone();
    fork["documents"]["main"]["bindings"]["list"]["data"] = json!({
        "nodes":{"read":{"operation":"count"},"also":{"operation":"count"}},
        "edges":[["$input","read"],["$input","also"],["read","$output"]]
    });
    for (document, zeros, bytes) in [(&case, 3, 2), (&both, 3, 4), (&fork, 6, 12)] {
        let (end, report) = try_nested(document, zeros, 1, bytes, None)
            .await
            .unwrap_err();
        assert_eq!(end, Ending::Refused);
        assert_eq!(report.stop.cause, Cause::Host);
        assert_eq!(report.stop.message.as_deref(), Some("bytes"));
    }
    try_nested(&both, 3, 1, 8, Some(2)).await.unwrap();
    try_nested(&fork, 6, 1, 21, Some(3)).await.unwrap();

    // An inner graph can forward its entire input with no binding
    // producing any output. The reader has to hold that whole batch.
    let mut through = case.clone();
    let bindings = &mut through["documents"]["main"]["bindings"];
    bindings["main"]["data"] = json!({
        "nodes":{"nested":{"operation":"list"},"after":{"operation":"count"}},
        "edges":[["$input","$output"],["$input","nested"],["nested","after"]]
    });
    bindings["list"]["data"] = json!({
        "nodes":{"discard":{"operation":"signal"}},
        "edges":[["$input","$output"],["$input","discard"]]
    });
    bindings["signal"] =
        json!({"operation":"signal","source":bindings["count"]["source"],"data":"signal"});
    through["documents"]["main"]["operations"]["signal"] = json!({});
    through["suppliers"]["signal"] =
        json!({"takes":"none","gives":"one","acts":"close","answers":[{"give":[]}]});
    try_nested(&through, 9, 1, 16, Some(1)).await.unwrap();
    let (end, report) = try_nested(&through, 9, 1, 6, None).await.unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.message.as_deref(), Some("bytes"));

    // An available early turn lets that same reader consume values
    // as they arrive. A shared reader instead needs both deliveries
    // of every input when there is no such turn.
    try_nested(&through, 9, 2, 6, Some(1)).await.unwrap();
    // The two receivers of one graph output must have room together.
    let mut fan = through.clone();
    let data = &mut fan["documents"]["main"]["bindings"]["main"]["data"];
    data["nodes"]["also"] = json!({"operation":"count"});
    data["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!(["nested", "also"]));
    try_nested(&fan, 9, 1, 24, Some(2)).await.unwrap();
    let (end, report) = try_nested(&fan, 9, 1, 16, None).await.unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.message.as_deref(), Some("bytes"));

    // The final receiver discards its input, but its enqueue still
    // overlaps the full backlog of the previous receiver.
    fan["documents"]["main"]["bindings"]["main"]["data"]["nodes"]["also"] =
        json!({"operation":"signal"});
    try_nested(&fan, 9, 1, 16, Some(1)).await.unwrap();
    let (end, report) = try_nested(&fan, 9, 1, 9, None).await.unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.message.as_deref(), Some("bytes"));

    let data = &mut through["documents"]["main"]["bindings"]["main"]["data"];
    data["nodes"]["after"]["inputValueDistribution"] = json!("shared");
    data["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!(["$input", "after"]));
    let (end, report) = try_nested(&through, 9, 1, 16, None).await.unwrap_err();
    assert_eq!(end, Ending::Refused);
    assert_eq!(report.stop.message.as_deref(), Some("bytes"));

    // A shared graph with a possible open producer reserves a turn
    // for its own caller's receiver. It can drain a much longer input.
    let main = &mut case["documents"]["main"];
    main["operations"]["signal"] = json!({});
    main["bindings"]["signal"] =
        json!({"operation":"signal","source":main["bindings"]["count"]["source"],"data":"signal"});
    main["bindings"]["main"]["data"] = json!({
        "nodes":{"nested":{"operation":"list","inputValueDistribution":"shared"},"signal":{"operation":"signal"}},
        "edges":[["$input","signal"],["$input","nested"],["signal","nested"]]
    });
    case["suppliers"]["signal"] =
        json!({"takes":"none","gives":"many","acts":"close","answers":[{"give":[]}]});
    try_nested(&case, 10, 2, 8, Some(1)).await.unwrap();
}

async fn try_nested(
    case: &Value,
    zeros: usize,
    turns: usize,
    bytes: usize,
    expected_readers: Option<usize>,
) -> Result<(), (Ending, Box<Report>)> {
    let validation = Document::from_json(exact(&case["documents"]["main"]))
        .validate()
        .unwrap();
    assert!(validation.conformant().is_some());
    let mut row = case["runs"][1].clone();
    row["host"]["callsAtOnce"] = json!(turns);
    let lab = Lab::new(case, &row);
    let plan = ob_graph::Complete::prepare(
        "main/main",
        lab.graph("main/main").unwrap(),
        &lab,
        lab.limits(),
        vec![exact(&json!(0)); zeros],
    )
    .await
    .unwrap();
    let pace = Pace {
        at_once: turns,
        ahead: 1,
        patience: Duration::from_secs(1),
        time: Some((Duration::from_secs(1), "long")),
        size: (bytes, "bytes"),
        calls: (10, "calls"),
    };

    let mut observed = Vec::new();
    let end = plan
        .run(&lab, pace, &Ledger::default(), async |value| {
            observed.push(loose(&value));
            Continue(())
        })
        .await;
    if let Some(readers) = expected_readers {
        if end.is_ok() {
            let got = lab.calls.borrow();
            assert_eq!(got["count"], vec![vec![json!(0); zeros]; readers]);
            if case["documents"]["main"]["bindings"]["main"]["data"]["nodes"]
                .get("signal")
                .is_some()
            {
                assert!(observed.is_empty());
                assert_eq!(got["signal"].len(), 1);
            } else {
                assert_eq!(observed, vec![json!(0); zeros]);
            }
        }
    } else {
        assert!(observed.is_empty(), "an early output: {observed:?}");
        assert!(lab.calls.borrow().is_empty());
    }
    end
}

#[tokio::test(start_paused = true)]
async fn a_script_that_acts_at_once_can_also_owe_an_answer() {
    let file = parse(include_str!("cases-2/waiting.json"));
    let example = list(&file["cases"])
        .iter()
        .find(|c| c["id"] == "a-log-that-is-silent-at-first")
        .unwrap();
    for action in ["first", "each"] {
        for (index, name) in [(0, "begun"), (1, "silent")] {
            let mut case = example.clone();
            case["suppliers"][name]["acts"] = json!(action);
            let row = &case["runs"][index];
            let lab = Lab::new(&case, row);
            let saw = play(&lab).await;
            assert_eq!(differs(&row["expect"], &saw, &lab), None, "{action} {name}");
        }
    }
}
