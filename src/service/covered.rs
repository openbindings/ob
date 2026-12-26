//! What a sign-in stored for an OBI at a URL was given for. Whoever publishes the
//! OBI can change what a name calls after a person gave the sign-in. So ob keeps a
//! note beside it: what each name called through each binding. Before a call sends
//! the sign-in, ob compares that call, and asks if it is another or a new one.
//!
//! Where a source has only an address, the note does not see what changes behind
//! that address.
use super::{Error, Result, Warnings, copyable, invoke, obi, quoted, store, text};
use crate::{
    install::applications,
    installed_kinds,
    kinds::Provider,
    output::{self, Warning},
    storage::RecordVersion,
};
use openbindings::{Binding, ConformantDocument, JsonRef, JsonValue};
use openbindings_context::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
};

/// The most bytes that one note may have. The document of a large service has
/// some thousand bindings, whose notes take about one of these.
pub(super) const LIMIT: usize = 4 << 20;

/// The note for one source. It holds no secret: all of it was published.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Covered {
    version: RecordVersion,
    document: String,
    source: String,
    /// The digest of the source's entry, as in its record.
    entry: Option<String>,
    /// What each key and alias called, by the keys of the bindings. All bindings
    /// are there, since a step of a graph that sends no sign-in can still say what
    /// one that does is for.
    calls: BTreeMap<String, BTreeMap<String, Noted>>,
}
/// A binding as it was. One of no known kind is never the same as another.
#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Noted {
    kind: String,
    /// The digest of the kind and the data of its source, which can be large.
    source: String,
    /// The members that a call can depend on, as one JSON object.
    binding: String,
}
impl Noted {
    fn of(document: JsonRef<'_>, binding: JsonRef<'_>) -> Self {
        let kept = (binding.members().into_iter().flatten()).filter_map(|member| {
            let name = member.name.as_str()?.into_owned();
            // The operation can have another key. Which binding a call uses is
            // settled, and no kind reads what an author adds beside the data.
            let aside = matches!(
                &*name,
                "operation" | "description" | "preference" | "deprecated"
            ) || name.starts_with("x-");
            (!aside).then(|| format!("{}:{}", quoted(&name), member.value.text()))
        });
        let kept: Vec<_> = kept.collect();
        let key = binding.get("source").and_then(JsonRef::as_str);
        let source = document.get("sources").zip(key);
        let source = source.and_then(|(all, key)| all.get(&key));
        let kind = source.and_then(|it| it.get("kind")?.as_str());
        let kind = kind.unwrap_or_default().into_owned();
        Self {
            source: super::entry::digest(&kind, source.and_then(|it| it.get("data"))),
            kind,
            binding: format!("{{{}}}", kept.join(",")),
        }
    }
    /// The one that a call uses.
    fn of_call(document: JsonRef<'_>, call: &Called) -> Self {
        let binding = document
            .get("bindings")
            .and_then(|all| all.get(&call.binding));
        binding.map_or_else(Self::default, |binding| Self::of(document, binding))
    }
    fn json(&self) -> Option<JsonValue> {
        JsonValue::parse(&self.binding).ok()
    }
    fn is_same_binding(&self, other: &Self) -> bool {
        let same = || self.json()?.semantic_eq(&other.json()?);
        self.binding == other.binding || same() == Some(true)
    }
    fn is(&self, other: &Self) -> bool {
        !self.kind.is_empty() && self.source == other.source && self.is_same_binding(other)
    }
    /// What it calls, in the words of its kind.
    fn words(&self) -> Option<String> {
        let binding = self.json()?;
        let builtins = installed_kinds::builtins();
        (builtins.for_invoke(&self.kind)?).call_name(binding.get("data")?)
    }
}

impl Covered {
    pub fn empty(key: &store::Key) -> Self {
        Self {
            version: RecordVersion,
            document: key.document.clone(),
            source: key.source.clone(),
            entry: key.entry().map(str::to_owned),
            calls: BTreeMap::new(),
        }
    }
    /// Every call of a document as it is.
    fn of(document: JsonRef<'_>, key: &store::Key) -> Self {
        let all = |part: &str| {
            let members = document.get(part).and_then(JsonRef::members);
            (members.into_iter().flatten())
                .filter_map(|member| Some((member.name.as_str()?.into_owned(), member.value)))
        };
        let mut of = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (key, binding) in all("bindings") {
            let operation = binding.get("operation").and_then(JsonRef::as_str);
            if let Some(operation) = operation {
                let of = of.entry(operation.into_owned()).or_default();
                of.insert(key, Noted::of(document, binding));
            }
        }
        let mut note = Self::empty(key);
        for (key, operation) in all("operations") {
            let called = of.remove(&key).unwrap_or_default();
            let aliases = operation.get("aliases").and_then(JsonRef::elements);
            for alias in aliases.into_iter().flatten().filter_map(JsonRef::as_str) {
                note.calls.insert(alias.into_owned(), called.clone());
            }
            note.calls.insert(key, called);
        }
        note
    }
    /// The note in these bytes, if it is for this very entry.
    pub fn read(bytes: &[u8], key: &store::Key) -> Option<Self> {
        let note: Self = serde_json::from_slice(bytes).ok()?;
        let same = note.document == key.document
            && note.source == key.source
            && note.entry.is_some()
            && note.entry.as_deref() == key.entry();
        same.then_some(note)
    }
    /// Its bytes, or why there is no room for them.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).expect("a note is JSON");
        if bytes.len() <= LIMIT {
            return Ok(bytes);
        }
        Err(Error::usage(format!(
            "the note would take {} bytes, and the limit is {}",
            text::grouped(bytes.len()),
            text::grouped(LIMIT)
        )))
    }
    pub fn add(&mut self, calls: &[(Called, Noted)]) {
        for (call, noted) in calls {
            let of_name = self.calls.entry(call.name.clone()).or_default();
            of_name.insert(call.binding.clone(), noted.clone());
        }
    }

    /// What was before a call that the sign-in was not given for, to be read after
    /// what it is now. None where it was given for this very call: this name with
    /// this binding, which is as it was. Another binding that was the same call says
    /// nothing of this one.
    fn differs(&self, call: &Called, now: &Noted, shows: &str) -> Option<String> {
        let Some(before) = self.calls.get(&call.name) else {
            return Some(String::new());
        };
        let was = before.get(&call.binding);
        if was.is_some_and(|was| was.is(now)) {
            return None;
        }
        let words: BTreeSet<_> = match was {
            Some(was) => was.words().into_iter().collect(),
            None => before.values().filter_map(Noted::words).collect(),
        };
        let words: Vec<_> = words.into_iter().collect();
        let mut said = match words.is_empty() || now.words().is_some_and(|it| words == [it]) {
            true => String::new(),
            false => format!(", and before {}", text::series(&words, "or")),
        };
        let key = &call.binding;
        let Some(was) = was else {
            let new = format!("; the binding {} is new for it", text::excerpt(key));
            return Some(said + &new);
        };
        if !was.is_same_binding(now) {
            let differs = applications::differs(key, was.json(), now.json(), shows);
            said.push_str(&format!("; {differs}"));
        }
        if was.source != now.source {
            said.push_str("; its source is not what it was");
        }
        Some(said)
    }
}

/// A call as it is made: the name a person or a graph gives, and the binding.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Called {
    pub name: String,
    pub binding: String,
}
/// One that would send what is stored for a source.
#[derive(Clone)]
pub(super) struct Sends {
    pub key: store::Key,
    pub call: Called,
    /// What is stored, as the call found it.
    pub found: store::Found,
}

/// Whether stored context of this kind holds something that may be a sign-in.
pub(super) fn may_sign_in(
    provider: Option<&Provider>,
    context: &Context,
    data: Option<JsonRef<'_>>,
) -> bool {
    if super::context::members(context).is_empty() {
        return false;
    }
    let held = provider.and_then(|it| it.held(context.value().value().view(), data));
    held.is_none_or(|held| held.unread || held.passed || !held.given.is_empty())
}

/// Notes what a sign-in that was just stored for `key` is given for: all of the
/// document as it is now. Where one was there before, and only something was added
/// to it, the note of that one stays, so that no change since goes unseen. Gives
/// what to say of it.
pub(super) fn note(
    store: &store::Store,
    key: &store::Key,
    provider: Option<&Provider>,
    (document, data): (JsonRef<'_>, Option<JsonRef<'_>>),
    (given, stored): (&Context, &store::Stored),
    whole: bool,
    warnings: &Warnings,
) -> Option<String> {
    let had = stored.had.as_ref().filter(|_| !whole).is_some_and(|had| {
        (had.choices.values().chain([&had.context]))
            .any(|context| may_sign_in(provider, context, data))
    });
    if had || !obi::is_url(&key.document) {
        return None;
    }
    if let Err(why) = store.cover(key, &Covered::of(document, key)) {
        warnings.warn(unnoted(&key.source, &why.message));
        return None;
    }
    may_sign_in(provider, given, data).then(|| {
        let document = obi::label(&key.document);
        format!("this sign-in counts for {document} as it is now")
    })
}

/// Whether a call through `binding` with `context` would send something of
/// `stored`. Where the kind cannot tell, it may.
pub(super) fn sends(
    provider: &Provider,
    binding: &Binding,
    context: &Context,
    stored: &Context,
) -> bool {
    let source = binding.source();
    let data = source.value().get("data");
    let context = context.value().value();
    if !may_sign_in(Some(provider), stored, data) {
        return false;
    }
    let held = provider.held(context.view(), data);
    let Some(held) = held.filter(|held| !held.unread && !held.passed) else {
        return true;
    };
    let given: Vec<_> = (held.given.iter())
        .filter(|one| {
            let (sent, stored) = (context.at(&one.at), stored.value().value().at(&one.at));
            super::carry::same(sent, stored)
        })
        .filter(|one| (held.login.as_ref()).is_none_or(|login| login.contains(&one.name)))
        .collect();
    if given.is_empty() {
        return false;
    }
    let of_binding = binding.value().get("data");
    let reach = provider.reach(data, Some(of_binding.as_slice()));
    let Some(credentials) = reach.credentials else {
        return true;
    };
    given.iter().any(|one| {
        credentials.get(&one.name).is_some_and(|sent| {
            // A server that a person chose is not one that the source tells of.
            let to = sent.to.as_ref().filter(|_| held.server.is_none());
            (one.origin.as_ref().zip(to)).is_none_or(|(origin, to)| to.contains(origin))
        })
    })
}

/// Who can be asked, and about what.
pub(super) struct Guard {
    pub document: ConformantDocument,
    /// The document as the person gave it.
    pub doc: String,
    pub may_ask: bool,
}
/// One call that a person makes, with all that it does.
#[derive(Clone, Default)]
pub(super) struct Calls {
    pub sends: Vec<Sends>,
    /// Where it is one of a graph: that, the graphs within it, and the steps that
    /// send nothing that is stored. What they give can be what the others send.
    pub others: Vec<Called>,
    /// The name of that graph.
    pub graph: Option<String>,
}

/// What a person has to agree to before the call sends a sign-in.
struct Open {
    /// What is said first, and its lines.
    head: String,
    lines: Vec<String>,
    /// The calls that a yes is for.
    calls: Vec<(Called, Noted)>,
}

impl Guard {
    /// Goes on where the sign-ins were given for this call, or where the person
    /// agrees now.
    pub async fn agreed(&self, calls: &Calls, so: &str, warnings: &Warnings) -> Result<()> {
        let store = store::Store::configured()?;
        let Some(open) = self.open(&store, calls) else {
            return Ok(());
        };
        if self.may_ask {
            let shown = format!("{}:\n  {}\n", open.head, open.lines.join("\n  "));
            output::stderr().write_all(shown.as_bytes())?;
            let asks = "Send it, and remember this call for the sign-in? [y/N] ";
            if invoke::confirm_call(asks, HINT).await? {
                for (source, why) in store.agree(&calls.sends, &open.calls, so)? {
                    warnings.warn(unnoted(&source, &why));
                }
                return Ok(());
            }
        }
        let mut error = Error::not_begun(format!("{}, and you have not agreed; {so}", open.head));
        // They are said once.
        error.details = if self.may_ask { vec![] } else { open.lines };
        error.hints = self.ways_out();
        Err(error)
    }
    /// The same as a warning, for a preflight, which sends nothing.
    pub fn would_ask(&self, calls: &Calls, warnings: &Warnings) -> Result<()> {
        let store = store::Store::configured()?;
        if let Some(open) = self.open(&store, calls) {
            let warning = Warning::new(format!("ob would ask before this call: {}", open.head));
            let mut warning = warning.hints(self.ways_out()).capped();
            for line in open.lines {
                warning.detail(line);
            }
            warnings.warn(warning);
        }
        Ok(())
    }
    fn ways_out(&self) -> Vec<String> {
        let doc = copyable(&self.doc);
        vec![
            format!("make the call at a terminal without --no-input, and ob asks. {HINT}"),
            format!(
                "ob runtime register <name> {doc} keeps the OBI as it is now, and a sign-in stored for app:<name> goes out without this question"
            ),
            "--context @FILE gives a sign-in for one call, which ob sends without this question. See ob help sign-ins"
                .into(),
        ]
    }

    /// What is open of this call, if anything is. For each of its sign-ins, all of
    /// its steps are compared.
    fn open(&self, store: &store::Store, calls: &Calls) -> Option<Open> {
        let document = self.document.value();
        let shows = format!("ob show {}", copyable(&self.doc));
        let sends: BTreeSet<_> = calls.sends.iter().map(|one| &one.call).collect();
        let others: BTreeSet<_> = calls.others.iter().collect();
        let all: Vec<_> = (sends.iter().chain(&others))
            .map(|call| ((*call).clone(), Noted::of_call(document, call)))
            .collect();
        let keys: BTreeMap<_, _> = (calls.sends.iter())
            .map(|one| (&one.key.source, &one.key))
            .collect();
        let (mut lines, mut sources, mut noted) = (vec![], vec![], true);
        for (source, key) in keys {
            let note = store.covered(key);
            let before = lines.len();
            for (call, now) in &all {
                let differs = match &note {
                    Some(note) => note.differs(call, now, &shows),
                    None => Some(String::new()),
                };
                lines.extend(differs.map(|differs| said(call, now, &differs)));
            }
            if lines.len() > before {
                sources.push(text::visible(source));
                noted &= note.is_some();
            }
        }
        if sources.is_empty() {
            return None;
        }
        let mut once = BTreeSet::new();
        lines.retain(|line| once.insert(line.clone()));
        let what = match &sources[..] {
            [one] => format!("the sign-in for source {one}"),
            all => format!("the sign-ins for sources {}", text::series(all, "and")),
        };
        let was = if sources.len() == 1 { "was" } else { "were" };
        let of = obi::label(&self.doc);
        let graph = calls.graph.as_ref().map(|graph| text::excerpt(graph));
        let head = match (noted, &graph) {
            (false, _) => format!("ob has no note of what {what} of {of} {was} given for"),
            (true, None) => format!("{what} of {of} {was} not given for this call"),
            (true, Some(graph)) => {
                format!("{what} of {of} {was} not given for this call of {graph}")
            }
        };
        if graph.is_some() {
            let sent = all.iter().filter(|(call, _)| sends.contains(call));
            let sent: Vec<_> = sent.map(|(call, now)| said(call, now, "")).collect();
            let (first, more) = output::shown_items(&sent);
            let more = match more {
                0 => String::new(),
                more => format!(" and {} more", text::grouped(more)),
            };
            lines.insert(0, format!("it goes out with {}{more}", first.join(", ")));
        }
        Some(Open {
            head,
            lines,
            calls: all,
        })
    }
}
/// A call in the words of its kind, or else by its binding, and then what was
/// before.
fn said(call: &Called, now: &Noted, before: &str) -> String {
    let name = text::excerpt(&call.name);
    match (now.words(), before.strip_prefix("; ")) {
        (Some(words), _) => format!("{name}: {words}{before}"),
        (None, Some(differs)) => format!("{name}: {differs}"),
        (None, None) => {
            let binding = text::excerpt(&call.binding);
            format!("{name}: the binding {binding}{before}")
        }
    }
}
/// What `--yes` is not for.
const HINT: &str = "--yes does not answer this";

fn unnoted(source: &str, why: &str) -> Warning {
    Warning::new(format!(
        "ob could not note what the sign-in for source {} was given for, so it asks before a call sends it: {why}",
        text::visible(source)
    ))
}
