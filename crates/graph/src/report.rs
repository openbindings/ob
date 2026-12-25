//! How a run ends, and what it tells its caller (OG-034 to OG-037).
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

/// What stopped a run, at one node or at none.
#[derive(Clone, Debug)]
pub struct Stop {
    pub cause: Cause,
    pub outcome: Option<Outcome>,
    /// The code of a failed call, unchanged.
    pub identifier: Option<String>,
    /// What the call ended with, unchanged.
    pub data: Option<JsonValue>,
    /// Whether the call's supplier says that the operation was not carried out.
    pub no_effect: bool,
}
impl Stop {
    pub fn of(cause: Cause) -> Self {
        Self {
            cause,
            outcome: None,
            identifier: None,
            data: None,
            no_effect: false,
        }
    }
    /// A call that ended without having done anything, `refused` or with the
    /// need for a context.
    pub fn undone(outcome: Outcome, data: Option<JsonValue>) -> Self {
        Self {
            outcome: Some(outcome),
            data,
            no_effect: true,
            ..Self::of(Cause::Call)
        }
    }
    pub(crate) fn at(self, node: Option<&str>) -> Report {
        Report {
            stop: self,
            node: node.map(str::to_owned),
            calls: Vec::new(),
        }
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
    fn words(self) -> impl Iterator<Item = (&'static str, usize)> {
        let all = [
            ("completed", self.completed),
            ("noEffect", self.no_effect),
            ("mayHaveActed", self.may_have_acted),
        ];
        all.into_iter().filter(|(_, count)| *count > 0)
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
}

/// The report of a run that ended without success (OG-036).
#[derive(Clone, Debug)]
pub struct Report {
    pub stop: Stop,
    pub node: Option<String>,
    /// The nodes that were called, in the order of the graph.
    pub calls: Vec<(String, Count)>,
}
impl Report {
    /// This report, as the one of the call that `node` made of an inner graph.
    #[must_use]
    pub fn within(self, node: &str) -> Self {
        let stop = match self.challenge() {
            Some(challenge) => Stop::undone(Outcome::ContextRequired, Some(challenge)),
            None => Stop::undone(Outcome::Refused, Some(self.json())),
        };
        stop.at(Some(node))
    }

    /// What the whole run needs, if it ended because a node's call needs a
    /// context: the description that the call gave, at the place of that node
    /// (OG-042, OG-043).
    pub fn challenge(&self) -> Option<JsonValue> {
        let needs = self.stop.outcome == Some(Outcome::ContextRequired);
        let (Some(own), Some(node)) = (self.stop.data.as_ref().filter(|_| needs), &self.node)
        else {
            return None;
        };
        let string = |text: &str| JsonValue::string(text).expect("text is a JSON string");
        let own = own.view();
        let said = own.get("message").and_then(JsonRef::as_str);
        let message = format!("{node}: {}", said.as_deref().unwrap_or("needs a context"));
        // With an identifier of its own, a reference in it still leads to it.
        let schema = own.get("schema").map(|schema| match schema.members() {
            Some(members) if schema.get("$id").is_none() => {
                let own =
                    members.map(|member| format!("{}:{}", member.name.text(), member.value.text()));
                // No two that are inside one another are equally long.
                let id = format!("urn:local:operation-graph:{}", schema.text().len());
                let all = std::iter::once(format!("\"$id\":{}", string(&id).text())).chain(own);
                format!("{{{}}}", all.collect::<Vec<_>>().join(","))
            }
            _ => schema.text().into_owned(),
        });
        let schema = schema.unwrap_or_else(|| "true".into());
        let node = string(node);
        let object = |name: &str, value: &str| {
            format!(r#"{{"type":"object","required":[{name}],"properties":{{{name}:{value}}}}}"#)
        };
        let schema = object("\"nodes\"", &object(&node.text(), &schema));
        let text = format!(
            r#"{{"message":{},"schema":{schema}}}"#,
            string(&message).text()
        );
        JsonValue::parse(text).ok()
    }

    /// The report as a value. A need for a context is not described in it.
    ///
    /// # Panics
    /// Never: it is written as JSON here.
    pub fn json(&self) -> JsonValue {
        let string = |text: &str| JsonValue::string(text).expect("text is a JSON string");
        let mut members = vec![("cause", string(self.stop.cause.word()).text().into_owned())];
        let mut add = |name, value: Option<&str>| {
            members.extend(value.map(|value| (name, string(value).text().into_owned())));
        };
        add("node", self.node.as_deref());
        add("outcome", self.stop.outcome.map(Outcome::word));
        add("identifier", self.stop.identifier.as_deref());
        let told = self.stop.outcome != Some(Outcome::ContextRequired);
        let data = self.stop.data.as_ref().filter(|_| told);
        members.extend(data.map(|data| ("data", data.text().into_owned())));
        if !self.calls.is_empty() {
            let calls = self.calls.iter().map(|(node, count)| {
                let words = count.words().map(|(word, count)| (word, count.to_string()));
                (string(node).text().into_owned(), object(words))
            });
            let calls: Vec<_> = calls
                .map(|(node, count)| format!("{node}:{count}"))
                .collect();
            members.push(("calls", format!("{{{}}}", calls.join(","))));
        }
        JsonValue::parse(object(members.into_iter())).expect("a report is JSON")
    }
}
fn object(members: impl Iterator<Item = (&'static str, String)>) -> String {
    let members: Vec<_> = members
        .map(|(name, value)| format!("\"{name}\":{value}"))
        .collect();
    format!("{{{}}}", members.join(","))
}
