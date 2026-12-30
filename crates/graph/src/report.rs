//! How a run ends, and what it tells its caller (OG-034 to OG-037).
use crate::FAILED;
use openbindings::{JsonRef, JsonValue};

/// The most bytes of a report or a challenge. An error of the SDK takes 64 KiB in
/// all, and one that is longer loses its code too.
const MOST: usize = 60 << 10;
/// The most characters of a message in one that is shortened.
const MESSAGE: usize = 1000;
const SHORTENED: &str = "(this report is shortened, as it would be too long)";
const SHORTENED_NEED: &str = "(this description is shortened, as it would be too long)";

/// What a report that would be too long leaves out, each of them also what stands
/// before it. Who did what comes last.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum LeftOut {
    Nothing,
    /// What the calls said, and the ends of long messages.
    Values,
    Within,
    Inner,
    Calls,
    /// All but the cause and the message.
    Names,
}
impl LeftOut {
    const ALL: [Self; 6] = [
        Self::Nothing,
        Self::Values,
        Self::Within,
        Self::Inner,
        Self::Calls,
        Self::Names,
    ];
}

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
    /// The host lets no call begin here, or cannot begin it.
    pub fn not_begun(why: impl Into<String>) -> Self {
        Self {
            no_effect: true,
            ..Self::said(Cause::Host, why)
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
    /// As the call itself would refuse the value, before anything is done.
    pub(crate) fn no_object() -> Self {
        let why = "a value that is no object comes to it, and it takes only objects";
        Self {
            message: Some(why.into()),
            ..Self::refused(None)
        }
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
            asked_again: Vec::new(),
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
    /// The nodes whose suppliers were asked a second time, with another sign-in
    /// (OG-033). One in a graph within is there with the names that lead to it, such
    /// as `order/pay`, if no other report in this one says it.
    pub asked_again: Vec<String>,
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
    /// description that the call gave, at the place of its node (OG-042). One that
    /// would be too long is shortened to what is missing (OG-043). Its message says
    /// so, and so does the second value.
    pub fn challenge(&self) -> Option<(JsonValue, bool)> {
        let Needs { nodes, description } = self.stop.needs.as_deref()?;
        let own = description.view();
        let said = own.get("message").and_then(JsonRef::as_str);
        let said = said.as_deref().unwrap_or("needs a context");
        let message = format!("{}: {said}", nodes.join(": "));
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
        // The SDK takes no challenge whose schema is no object.
        let any = || "{}".to_owned();
        let at_its_place = |schema: String| {
            let nodes = nodes.iter();
            nodes.rfold(schema, |schema, node| around(around(schema, node), "nodes"))
        };
        let short = format!("{} {SHORTENED_NEED}", cut(&message));
        let forms = [
            (&message, at_its_place(schema.unwrap_or_else(any)), false),
            (&short, at_its_place(any()), true),
            (&short, any(), true),
        ];
        forms.into_iter().find_map(|(message, schema, shortened)| {
            let message = quoted(message);
            let form = fits(format!(r#"{{"message":{message},"schema":{schema}}}"#));
            Some((form?, shortened))
        })
    }

    /// The report as a value. One that would be too long is shortened, and says so
    /// in its message.
    pub fn json(&self) -> JsonValue {
        let form = |left_out| match left_out {
            LeftOut::Nothing => self.text(left_out),
            _ => {
                let mut short = self.clone();
                let said = short.stop.message.as_deref().map(cut).unwrap_or_default();
                short.stop.message = Some(format!("{said} {SHORTENED}").trim_start().into());
                short.text(left_out)
            }
        };
        let mut forms = LeftOut::ALL.into_iter().map(form);
        // The last of them always fits.
        forms.find_map(fits).unwrap_or_else(JsonValue::null)
    }
    fn text(&self, left_out: LeftOut) -> String {
        let stop = &self.stop;
        let keeps = |what| left_out < what;
        let (values, names) = (keeps(LeftOut::Values), keeps(LeftOut::Names));
        let word = |word: Option<&str>| word.filter(|_| names).map(quoted);
        let value = |value: &Option<JsonValue>| {
            let value = value.as_ref().filter(|_| values)?;
            Some(value.text().into_owned())
        };
        let message = stop.message.as_deref();
        let needs = stop.needs.as_ref().filter(|_| values).map(|needs| {
            let nodes: Vec<_> = needs.nodes.iter().map(|node| quoted(node)).collect();
            let description = needs.description.text();
            let nodes = nodes.join(",");
            format!(r#"{{"nodes":[{nodes}],"description":{description}}}"#)
        });
        let within = (self.within.iter())
            .filter(|_| keeps(LeftOut::Within))
            .map(|(node, report)| {
                let node = quoted(node);
                format!(r#"{{"node":{node},"report":{}}}"#, report.text(left_out))
            })
            .collect::<Vec<_>>();
        let calls = self.calls.iter();
        let calls = calls.map(|(node, count)| (quoted(node), count.json()));
        let again: Vec<_> = self.asked_again.iter().map(|node| quoted(node)).collect();
        let members = [
            ("cause", Some(quoted(stop.cause.word()))),
            ("node", word(self.node.as_deref())),
            ("outcome", word(stop.outcome.map(Outcome::word))),
            ("identifier", word(stop.identifier.as_deref())),
            (
                "data",
                match stop.report.as_ref() {
                    None => value(&stop.data),
                    Some(it) => keeps(LeftOut::Inner).then(|| it.text(left_out)),
                },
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
            (
                "message",
                message.map(|said| match values || said.ends_with(SHORTENED) {
                    true => quoted(said),
                    false => quoted(&cut(said)),
                }),
            ),
            (
                "askedAgain",
                (keeps(LeftOut::Calls) && !again.is_empty())
                    .then(|| format!("[{}]", again.join(","))),
            ),
            (
                "calls",
                (keeps(LeftOut::Calls) && !self.calls.is_empty()).then(|| object(calls)),
            ),
        ];
        object((members.into_iter()).filter_map(|(name, value)| Some((quoted(name), value?))))
    }
}
/// The text as a value, if it is not too long, and not nested too deep.
fn fits(text: String) -> Option<JsonValue> {
    (text.len() <= MOST).then(|| JsonValue::parse(text).ok())?
}
/// Its first characters, if there are too many.
fn cut(text: &str) -> String {
    match text.char_indices().nth(MESSAGE) {
        None => text.into(),
        Some((end, _)) => format!("{}...", &text[..end]),
    }
}
fn quoted(text: &str) -> String {
    match JsonValue::string(text) {
        Ok(text) => text.text().into_owned(),
        // It has megabytes, so nothing with it fits anyway.
        Err(_) => quoted(&cut(text)),
    }
}
fn object(members: impl Iterator<Item = (String, String)>) -> String {
    let members: Vec<_> = members
        .map(|(name, value)| format!("{name}:{value}"))
        .collect();
    format!("{{{}}}", members.join(","))
}
