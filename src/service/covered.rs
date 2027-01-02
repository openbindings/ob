//! What a sign-in stored for an OBI in a file or at a URL was given for. Whoever
//! publishes the OBI can change what a name calls after a person gave the sign-in,
//! and so can whoever changes the file: a person, a program, ob get or Git. So ob
//! keeps a note beside it: what each name called through each binding. Before a
//! call sends the sign-in, ob compares that call, and asks if it is another or a
//! new one.
//!
//! Where a source has only an address, the note does not see what changes behind
//! that address.
use super::{Error, Result, Warnings, context, copyable, invoke, obi, quoted, store, text};
use crate::{
    install::review,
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
    /// The act that gave the sign-in, as in its record. The note says nothing of
    /// another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given: Option<String>,
    /// What each key and alias called, by the keys of the bindings. All bindings
    /// are there, since a step of a graph that sends no sign-in can still say what
    /// one that does is for.
    calls: BTreeMap<String, BTreeMap<String, Noted>>,
}
/// A binding as it was. One of no known kind is never the same as another.
#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Noted {
    kind: String,
    /// The digest of the kind and the data of its source, which can be large. For
    /// a file, of what the data says of this call, where the kind can tell that:
    /// the source of a file changes with any edit, and one at a URL has a record
    /// for exactly what it was.
    source: String,
    /// The members that a call can depend on, as one JSON object.
    binding: String,
    /// It was so before a sign-in was given that is noted here too, and is not any
    /// more. So it only tells what was before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    past: bool,
}
impl Noted {
    fn of(document: JsonRef<'_>, binding: JsonRef<'_>, is_file: bool) -> Self {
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
        let data = source.and_then(|it| it.get("data"));
        let said = || {
            let (data, binding) = data.zip(binding.get("data"))?;
            let builtins = installed_kinds::builtins();
            builtins.for_invoke(&kind)?.said(data, binding)
        };
        let said = is_file.then(said).flatten();
        Self {
            source: super::entry::digest(&kind, said.as_ref().map(JsonValue::view).or(data)),
            kind,
            binding: format!("{{{}}}", kept.join(",")),
            past: false,
        }
    }
    /// The one that a call uses.
    fn of_call(document: JsonRef<'_>, call: &Called, is_file: bool) -> Self {
        let binding = document
            .get("bindings")
            .and_then(|all| all.get(&call.binding));
        binding.map_or_else(Self::default, |it| Self::of(document, it, is_file))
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
        Some(self.named()?.0)
    }
    /// The same, with the members of its data that these words tell.
    fn named(&self) -> Option<(String, &'static [&'static str])> {
        let (binding, builtins) = (self.json()?, installed_kinds::builtins());
        let kind = builtins.for_invoke(&self.kind)?;
        Some((kind.call_name(binding.get("data")?)?, kind.named_members()))
    }
    /// Whether it is a graph, whose steps are other calls.
    fn makes_calls(&self) -> bool {
        let builtins = installed_kinds::builtins();
        (builtins.for_invoke(&self.kind)).is_some_and(|kind| kind.makes_calls())
    }
}

impl Covered {
    pub fn empty(key: &store::Key, given: Option<&str>) -> Self {
        Self {
            version: RecordVersion,
            document: key.document.clone(),
            source: key.source.clone(),
            entry: key.entry().map(str::to_owned),
            given: given.map(str::to_owned),
            calls: BTreeMap::new(),
        }
    }
    /// Every call of a document as it is.
    fn of(document: JsonRef<'_>, key: &store::Key, given: Option<&str>) -> Self {
        let is_file = !obi::is_url(&key.document);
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
                of.insert(key, Noted::of(document, binding, is_file));
            }
        }
        let mut note = Self::empty(key, given);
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
    /// The note in these bytes, if it is for this source.
    pub fn read(bytes: &[u8], key: &store::Key) -> Option<Self> {
        let note: Self = serde_json::from_slice(bytes).ok()?;
        (note.document == key.document && note.source == key.source).then_some(note)
    }
    /// Whether it is for the sign-in that this act gave.
    pub fn is_of(&self, given: Option<&str>) -> bool {
        self.given.as_deref() == given
    }
    /// The same for a file with another path, whose source is this one.
    pub fn moved_to(mut self, key: &store::Key) -> Self {
        self.document.clone_from(&key.document);
        self.source.clone_from(&key.source);
        self.entry = key.entry().map(str::to_owned);
        self
    }
    /// For another sign-in beside the one that it was for. Neither was given for
    /// all that the other one was, so what is not as in `now` counts for none.
    fn shared_with(mut self, now: &Self) -> Self {
        for (name, bindings) in &mut self.calls {
            let is = now.calls.get(name);
            for (binding, was) in bindings {
                let is = is.and_then(|all| all.get(binding));
                was.past |= !is.is_some_and(|is| was.is(is));
            }
        }
        self.given.clone_from(&now.given);
        self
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

    /// What was before a call that the sign-in was not given for. None where it was
    /// given for this very call: this name with this binding, which is as it was.
    /// Another binding that was the same call says nothing of this one.
    fn before(&self, call: &Called, now: &Noted) -> Option<Before<'_>> {
        let Some(before) = self.calls.get(&call.name) else {
            return Some(Before::default());
        };
        let was = before.get(&call.binding);
        match was.filter(|was| was.is(now)) {
            None => Some(Before::of(was, before)),
            Some(was) => was.past.then(Before::default),
        }
    }
    /// The calls of `now` that are noted here and are not what they were, in words.
    /// Names that call the same through the same binding are told together.
    fn changes(&self, now: &Self) -> Vec<Words> {
        // If the source at a URL has changed, no call has the same one, and that
        // alone does not make it another call.
        let as_before = !obi::is_url(&self.document) || self.entry == now.entry;
        let same = |was: &Noted, is: &Noted| match as_before {
            true => was.is(is),
            false => was.kind == is.kind && was.is_same_binding(is),
        };
        let mut told: Vec<((&str, Words), Vec<String>)> = vec![];
        for (name, bindings) in &now.calls {
            let Some(before) = self.calls.get(name).filter(|it| !it.is_empty()) else {
                continue;
            };
            for (binding, is) in bindings {
                let was = before.get(binding);
                let known = match was {
                    Some(was) => same(was, is),
                    // Only its key is new.
                    None => before.values().any(|was| same(was, is)),
                };
                if known {
                    continue;
                }
                let words = is.told(binding, &Before::of(was, before));
                let call = (&**binding, words);
                let name = text::excerpt(name);
                match told.iter_mut().find(|(told, _)| *told == call) {
                    Some((_, names)) => names.push(name),
                    None => told.push((call, vec![name])),
                }
            }
        }
        (told.into_iter())
            .map(|((_, (words, cut)), names)| {
                (format!("{}: {words}", text::series(&names, "and")), cut)
            })
            .collect()
    }
}

/// A call in words, and whether a part of it is left out.
type Words = (String, bool);

/// What there was before a call that is new or another one.
#[derive(Default)]
struct Before<'a> {
    was: Option<&'a Noted>,
    /// Whether the name was there, and called through other bindings.
    is_new_binding: bool,
    /// What the name called, in the words of the kinds.
    words: Vec<String>,
}
impl<'a> Before<'a> {
    fn of(was: Option<&'a Noted>, all: &'a BTreeMap<String, Noted>) -> Self {
        let words: BTreeSet<_> = match was {
            Some(was) => was.words().into_iter().collect(),
            None => all.values().filter_map(Noted::words).collect(),
        };
        Self {
            was,
            is_new_binding: was.is_none(),
            words: words.into_iter().collect(),
        }
    }
}
impl Noted {
    /// The call in words, with all that the binding `key` fixes of it, and then what
    /// was before.
    fn told(&self, key: &str, before: &Before<'_>) -> Words {
        let (words, named) = self.named().unzip();
        let named = named.unwrap_or_default();
        let same_name = before.words.is_empty() || before.words.first() == words.as_ref();
        let (is, was) = (self.json(), before.was.and_then(Self::json));
        let binding = format!("the binding {}", text::excerpt(key));
        let mut said = words.clone().unwrap_or_else(|| binding.clone());
        let Some(is) = &is else {
            return (said, false);
        };
        let was = was.as_ref().map(JsonValue::view);
        let told = review::binding_told(was, is.view(), (named, same_name));
        let has = told.has.join("; ");
        if was.is_none() && !has.is_empty() {
            let with = if words.is_some() { ", with" } else { " has" };
            said.push_str(&format!("{with} {has}"));
        }
        if !(before.words.is_empty() || words.is_some_and(|it| before.words == [it])) {
            said.push_str(&format!(
                ", and before {}",
                text::series(&before.words, "or")
            ));
        }
        if !told.differs.is_empty() {
            let differs = told.differs.join("; ");
            match said == binding {
                true => said.push_str(&format!(" has {differs}")),
                false => said.push_str(&format!("; {binding} has {differs}")),
            }
        }
        if was.is_some() && !has.is_empty() {
            said.push_str(&format!("; as before, it has {has}"));
        }
        if before.was.is_some_and(|was| was.source != self.source) {
            said.push_str("; its source is not what it was");
        }
        if before.is_new_binding {
            said.push_str(&format!("; {binding} is new for it"));
        }
        if told.cut {
            said.push_str("; not all of it is shown");
        }
        (said, told.cut)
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

/// All that is stored and may be a sign-in: the operation if it is for one alone,
/// the place, and the value, as JSON.
type SignIns = Vec<(Option<String>, String, JsonValue)>;
fn sign_ins(key: &store::Key, (context, choices): (&Context, &store::Choices)) -> SignIns {
    let Some((kind, data)) = key.kind_and_data() else {
        return vec![];
    };
    let builtins = installed_kinds::builtins();
    let provider = builtins.for_invoke(kind);
    let all = (choices.iter())
        .map(|(operation, own)| (Some(operation), own))
        .chain([(None, context)]);
    let mut found = vec![];
    for (operation, context) in all {
        if !may_sign_in(provider, context, data) {
            continue;
        }
        let held = provider.and_then(|it| it.held(context.value().value().view(), data));
        let places: Vec<_> = match held.filter(|held| !held.unread && !held.passed) {
            Some(held) => held.given.into_iter().map(|one| one.at).collect(),
            // Any part of it can be one.
            None => (context::members(context).into_iter())
                .map(|(name, _)| format!("/{}", super::challenge::token(&name)))
                .collect(),
        };
        for at in places {
            if let Some(value) = context.value().value().at(&at) {
                found.push((operation.cloned(), at, value.to_owned()));
            }
        }
    }
    found
}
/// Whether each of these is also there.
fn is_among(one: &(Option<String>, String, JsonValue), all: &SignIns) -> bool {
    all.iter().any(|other| {
        (&one.0, &one.1) == (&other.0, &other.1)
            && super::carry::same(Some(one.2.view()), Some(other.2.view()))
    })
}
/// Whether storing `next` where `had` was gives a sign-in that was not there.
pub(super) fn gives(
    key: &store::Key,
    had: Option<&store::Found>,
    next: (&Context, &store::Choices),
) -> bool {
    let had = had.map_or_else(Vec::new, |had| sign_ins(key, (&had.context, &had.choices)));
    (sign_ins(key, next).iter()).any(|one| !is_among(one, &had))
}

/// What a person has stored for a source.
pub(super) struct Given<'a> {
    pub had: Option<&'a store::Found>,
    pub now: &'a store::Found,
    /// All of it is given now, also what is as it was.
    pub whole: bool,
}
/// Notes what a sign-in that was just stored for `key` is given for: all of the
/// document as it is now. Where another one stays beside it, only what was noted
/// for that one and is as it was, so that no change since goes unseen. Gives what
/// to say of it. The caller holds the lock of the store.
pub(super) fn note(
    store: &store::Store,
    key: &store::Key,
    document: JsonRef<'_>,
    Given { had, now, whole }: &Given<'_>,
) -> Result<Option<String>> {
    let of = |found: &store::Found| sign_ins(key, (&found.context, &found.choices));
    let (had_all, all) = (had.map_or_else(Vec::new, of), of(now));
    let is_new = all.iter().any(|one| !is_among(one, &had_all));
    if all.is_empty() || !whole && !is_new {
        return Ok(None);
    }
    let stays = !whole && all.iter().any(|one| is_among(one, &had_all));
    let now = Covered::of(document, key, now.given.as_deref());
    if stays {
        let of_had = had.and_then(|had| store.covered(key, had.given.as_deref()));
        if let Some(note) = of_had {
            store.cover(key, &note.shared_with(&now))?;
        }
        return Ok(None);
    }
    let before = store.noted(key);
    store.cover(key, &now)?;
    let changes = before.map_or_else(Vec::new, |before| before.changes(&now));
    // Whoever has the file can read it, so only what may be unexpected is told.
    if changes.is_empty() && !obi::is_url(&key.document) {
        return Ok(None);
    }
    let mut said = format!(
        "this sign-in counts for {} as it is now",
        named(&key.document)
    );
    if !changes.is_empty() {
        said.push_str(". These calls are not what they were for the one before:");
        let mut any_cut = false;
        for (line, cut) in changes.iter().take(output::SHOWN) {
            said.push_str(&format!("\n  {line}"));
            any_cut |= cut;
        }
        if let more @ 1.. = changes.len().saturating_sub(output::SHOWN) {
            said.push_str(&format!("\n  and {} more", text::grouped(more)));
        }
        if any_cut {
            said.push_str(&format!("\n{}", read_whole(&typed(&key.document))));
        }
    }
    Ok(Some(said))
}
/// The document of a key as a person gives it.
fn typed(document: &str) -> std::borrow::Cow<'_, str> {
    match obi::is_url(document) {
        true => document.into(),
        false => context::as_typed(document),
    }
}
fn named(document: &str) -> String {
    obi::label(&typed(document)).into_owned()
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
    /// Whether they leave out a part of the call.
    cut: bool,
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
            if open.cut {
                writeln!(output::stderr(), "{}", read_whole(&self.doc))?;
            }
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
        error.hints = self.ways_out(open.cut);
        Err(error)
    }
    /// The same as a warning, for a preflight, which sends nothing.
    pub fn would_ask(&self, calls: &Calls, warnings: &Warnings) -> Result<()> {
        let store = store::Store::configured()?;
        if let Some(open) = self.open(&store, calls) {
            let warning = Warning::new(format!("ob would ask before this call: {}", open.head));
            let mut warning = warning.hints(self.ways_out(open.cut)).capped();
            for line in open.lines {
                warning.detail(line);
            }
            warnings.warn(warning);
        }
        Ok(())
    }
    fn ways_out(&self, cut: bool) -> Vec<String> {
        let whole = cut.then(|| read_whole(&self.doc));
        let others = [
            format!("make the call at a terminal without --no-input, and ob asks. {HINT}"),
            "--context @FILE gives a sign-in for one call, which ob sends without this question. See ob help sign-ins"
                .into(),
        ];
        whole.into_iter().chain(others).collect()
    }

    /// What is open of this call, if anything is. For each of its sign-ins, all of
    /// its steps are compared.
    fn open(&self, store: &store::Store, calls: &Calls) -> Option<Open> {
        let document = self.document.value();
        let is_file = (calls.sends.iter()).any(|one| !obi::is_url(&one.key.document));
        let sends: BTreeSet<_> = calls.sends.iter().map(|one| &one.call).collect();
        let others: BTreeSet<_> = calls.others.iter().collect();
        let all: Vec<_> = (sends.iter().chain(&others))
            .map(|call| ((*call).clone(), Noted::of_call(document, call, is_file)))
            .collect();
        let notes: BTreeMap<_, _> = (calls.sends.iter())
            .map(|one| {
                let note = store.covered(&one.key, one.found.given.as_deref());
                (&one.key.source, note)
            })
            .collect();
        let (mut lines, mut known, mut sources) = (vec![], vec![], BTreeSet::new());
        let (mut graph_is_open, mut any_cut) = (false, false);
        for (call, now) in &all {
            let mut open = BTreeSet::new();
            for (source, note) in &notes {
                let before = match note {
                    Some(note) => note.before(call, now),
                    None => Some(Before::default()),
                };
                if let Some(before) = before {
                    sources.insert(text::visible(source));
                    open.insert(now.told(&call.binding, &before));
                }
            }
            let name = text::excerpt(&call.name);
            graph_is_open |= !open.is_empty() && now.makes_calls();
            if open.is_empty() {
                known.push((call, now, name));
            } else {
                any_cut |= open.iter().any(|(_, cut)| *cut);
                lines.extend(open.iter().map(|(told, _)| format!("{name}: {told}")));
            }
        }
        if sources.is_empty() {
            return None;
        }
        // Other steps are what a graph does that is new or another one.
        for (call, now, name) in known {
            if graph_is_open || sends.contains(call) {
                let (told, cut) = now.told(&call.binding, &Before::default());
                any_cut |= cut;
                lines.push(format!("{name}: {told}, as before"));
            }
        }
        let noted = notes.values().all(Option::is_some);
        let sources: Vec<_> = sources.into_iter().collect();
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
            let sent: Vec<_> = sends.iter().map(|call| text::excerpt(&call.name)).collect();
            lines.insert(
                0,
                format!("it goes out with {}", text::series(&sent, "and")),
            );
        }
        Some(Open {
            head,
            lines,
            cut: any_cut,
            calls: all,
        })
    }
}
/// How to read all of a call that is too long to show, and make that very call.
/// A second look at a URL would not do: its server can answer that with
/// something else.
fn read_whole(doc: &str) -> String {
    if !obi::is_url(doc) {
        return format!(
            "not all of the call is shown. Read it whole in {} before you agree",
            obi::label(doc)
        );
    }
    format!(
        "not all of the call is shown. To read it whole, save the OBI with ob get {} saved.obi.json, and read and call that file, since the server can answer the next request with another one. The file needs a sign-in of its own: ob context set saved.obi.json <source> @FILE",
        copyable(doc)
    )
}
/// What `--yes` is not for.
const HINT: &str = "--yes does not answer this";

pub(super) fn unnoted(source: &str, why: &str) -> Warning {
    Warning::new(format!(
        "ob could not note what the sign-in for source {} was given for, so it asks before a call sends it: {why}",
        text::visible(source)
    ))
}
