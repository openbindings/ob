//! How a run ends, and what it tells its caller (OG-034 to OG-037).
use crate::FAILED;
use openbindings::{JsonRef, JsonValue};

/// Why a run ended without success (OG-037).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Graph,
    Supplier,
    Loop,
    Several,
    Call,
    NotTaken,
    /// The caller's input broke off.
    Input,
    /// The caller does not want the run any more, or the run around it stopped.
    Cancelled,
    Host,
}
impl Cause {
    pub fn word(self) -> &'static str {
        match self {
            Self::Graph => "graph",
            Self::Supplier => "supplier",
            Self::Loop => "loop",
            Self::Several => "several",
            Self::Call => "call",
            Self::NotTaken => "notTaken",
            Self::Input => "input",
            Self::Cancelled => "cancelled",
            Self::Host => "host",
        }
    }
}
/// How a call ended that did not end in success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Refused,
    ContextRequired,
    Failed,
}
impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::ContextRequired => "contextRequired",
            Self::Failed => "failed",
        }
    }
}

/// The context that a call needs (OG-043).
#[derive(Clone, Debug)]
pub struct Needs {
    /// The nodes that lead to that call, from the outside in.
    pub nodes: Vec<String>,
    /// What the call said, unchanged.
    pub description: JsonValue,
}

/// What stopped a run, at one node or at none.
#[derive(Clone, Debug)]
pub struct Stop {
    pub cause: Cause,
    pub outcome: Option<Outcome>,
    /// The code of a failed call, unchanged.
    pub identifier: Option<String>,
    /// What the call ended with, unchanged.
    pub data: Option<JsonValue>,
    /// Why the call was refused, unchanged, where it had data beside that.
    pub reason: Option<JsonValue>,
    pub needs: Option<Box<Needs>>,
    /// The report of the call, if it was a graph. That is its data.
    pub report: Option<Box<Report>>,
    /// Whether the call's supplier says that the operation was not carried out.
    pub no_effect: bool,
    /// Why, for a person. Nothing depends on it.
    pub message: Option<String>,
}
impl Stop {
    pub fn of(cause: Cause) -> Self {
        Self {
            cause,
            outcome: None,
            identifier: None,
            data: None,
            reason: None,
            needs: None,
            report: None,
            no_effect: false,
            message: None,
        }
    }
    pub fn said(cause: Cause, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::of(cause)
        }
    }
    /// A call that was refused, without having done anything.
    pub fn refused(data: Option<JsonValue>) -> Self {
        Self {
            outcome: Some(Outcome::Refused),
            data,
            no_effect: true,
            ..Self::of(Cause::Call)
        }
    }
    /// A call that did nothing, as it needs a context. This describes it.
    pub fn needs(description: JsonValue) -> Self {
        Self {
            outcome: Some(Outcome::ContextRequired),
            needs: Some(Box::new(Needs {
                nodes: Vec::new(),
                description,
            })),
            ..Self::refused(None)
        }
    }
    pub(crate) fn several() -> Self {
        let why = "several values come to it, and it takes one";
        Self::said(Cause::Several, why)
    }
    pub(crate) fn not_taken() -> Self {
        Self::said(
            Cause::NotTaken,
            "it ended before it had taken all of its values",
        )
    }
    pub(crate) fn at(mut self, node: Option<&str>) -> Box<Report> {
        if let (Some(needs), Some(node)) = (&mut self.needs, node) {
            needs.nodes.insert(0, node.to_owned());
        }
        Box::new(Report {
            stop: self,
            node: node.map(str::to_owned),
            within: Vec::new(),
            finished_runs: None,
            calls: Vec::new(),
        })
    }
}

/// How the calls of one node counted (OG-035).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub completed: usize,
    pub no_effect: usize,
    pub may_have_acted: usize,
}
impl Count {
    fn json(self) -> String {
        let all = [
            ("completed", self.completed),
            ("noEffect", self.no_effect),
            ("mayHaveActed", self.may_have_acted),
        ];
        let counted = all.into_iter().filter(|(_, count)| *count > 0);
        object(counted.map(|(word, count)| (quoted(word), count.to_string())))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Nothing was done.
    Refused,
    /// Nothing was done, and a call needs a context.
    ContextRequired,
    /// Something was done or may have been.
    Failed,
    /// Somebody did not want it any more. Something may have been done.
    Cancelled,
}

/// The report of a run that ended without success (OG-036).
#[derive(Clone, Debug)]
pub struct Report {
    pub stop: Stop,
    pub node: Option<String>,
    /// The nodes whose graphs were still at work then, with their reports.
    pub within: Vec<(String, Report)>,
    /// How many runs of a graph with `each` ended in success, once one has begun.
    pub finished_runs: Option<usize>,
    /// The nodes that were called, in the order of the graph.
    pub calls: Vec<(String, Count)>,
}
impl Report {
    /// A run that was refused before its first call.
    pub fn refused(stop: Stop) -> Box<Self> {
        stop.at(None)
    }

    /// How the call of a graph ended whose run ended so.
    pub(crate) fn into_stop(self: Box<Self>, ending: Ending) -> Stop {
        match (ending, self.stop.needs.clone()) {
            (Ending::ContextRequired, Some(needs)) => Stop {
                needs: Some(needs),
                outcome: Some(Outcome::ContextRequired),
                ..Stop::refused(None)
            },
            (Ending::Refused | Ending::ContextRequired, _) => Stop {
                report: Some(self),
                ..Stop::refused(None)
            },
            (Ending::Failed | Ending::Cancelled, _) => Stop {
                outcome: Some(Outcome::Failed),
                identifier: Some(FAILED.into()),
                report: Some(self),
                ..Stop::of(Cause::Call)
            },
        }
    }
    /// This report of a run that did not begin, as the one of the run around it.
    pub(crate) fn within(self: Box<Self>, node: &str) -> Box<Self> {
        let ending = match self.stop.outcome {
            Some(Outcome::ContextRequired) => Ending::ContextRequired,
            _ => Ending::Refused,
        };
        self.into_stop(ending).at(Some(node))
    }

    /// What the whole run needs, if it ended because a call needs a context: the
    /// description that the call gave, at the place of its node (OG-042).
    ///
    /// # Panics
    /// Never: it is written as JSON here.
    pub fn challenge(&self) -> Option<JsonValue> {
        let Needs { nodes, description } = self.stop.needs.as_deref()?;
        let own = description.view();
        let said = own.get("message").and_then(JsonRef::as_str);
        let said = said.as_deref().unwrap_or("needs a context");
        let message = quoted(&format!("{}: {said}", nodes.join(": ")));
        let schema = own.get("schema").map(|schema| match schema.members() {
            // With an identifier of its own, a reference in it still leads to it.
            Some(members) if schema.get("$id").is_none() => {
                let id = (quoted("$id"), quoted("urn:local:operation-graph:needs"));
                let own = members.map(|it| (it.name.text().into(), it.value.text().into()));
                object(std::iter::once(id).chain(own))
            }
            _ => schema.text().into_owned(),
        });
        let around = |schema: String, name: &str| {
            let name = quoted(name);
            format!(r#"{{"type":"object","required":[{name}],"properties":{{{name}:{schema}}}}}"#)
        };
        let schema = nodes
            .iter()
            .rfold(schema.unwrap_or("true".into()), |schema, node| {
                around(around(schema, node), "nodes")
            });
        let text = format!(r#"{{"message":{message},"schema":{schema}}}"#);
        Some(JsonValue::parse(text).expect("a challenge is JSON"))
    }

    /// The report as a value.
    ///
    /// # Panics
    /// Never: it is written as JSON here.
    pub fn json(&self) -> JsonValue {
        JsonValue::parse(self.text()).expect("a report is JSON")
    }
    fn text(&self) -> String {
        let stop = &self.stop;
        let word = |word: Option<&str>| word.map(quoted);
        let value = |value: &Option<JsonValue>| Some(value.as_ref()?.text().into_owned());
        let needs = stop.needs.as_ref().map(|needs| {
            let nodes: Vec<_> = needs.nodes.iter().map(|node| quoted(node)).collect();
            let description = needs.description.text();
            let nodes = nodes.join(",");
            format!(r#"{{"nodes":[{nodes}],"description":{description}}}"#)
        });
        let within = (self.within.iter())
            .map(|(node, report)| {
                let node = quoted(node);
                format!(r#"{{"node":{node},"report":{}}}"#, report.text())
            })
            .collect::<Vec<_>>();
        let calls = self.calls.iter();
        let calls = calls.map(|(node, count)| (quoted(node), count.json()));
        let members = [
            ("cause", word(Some(stop.cause.word()))),
            ("node", word(self.node.as_deref())),
            ("outcome", word(stop.outcome.map(Outcome::word))),
            ("identifier", word(stop.identifier.as_deref())),
            (
                "data",
                stop.report
                    .as_ref()
                    .map_or_else(|| value(&stop.data), |it| Some(it.text())),
            ),
            ("reason", value(&stop.reason)),
            ("needs", needs),
            (
                "within",
                (!within.is_empty()).then(|| format!("[{}]", within.join(","))),
            ),
            (
                "finishedRuns",
                self.finished_runs.map(|runs| runs.to_string()),
            ),
            ("message", word(stop.message.as_deref())),
            ("calls", (!self.calls.is_empty()).then(|| object(calls))),
        ];
        object((members.into_iter()).filter_map(|(name, value)| Some((quoted(name), value?))))
    }
}
fn quoted(text: &str) -> String {
    let text = JsonValue::string(text).expect("text is a JSON string");
    text.text().into_owned()
}
fn object(members: impl Iterator<Item = (String, String)>) -> String {
    let members: Vec<_> = members
        .map(|(name, value)| format!("{name}:{value}"))
        .collect();
    format!("{{{}}}", members.join(","))
}
