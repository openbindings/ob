//! A review in words, for the person who decides by it.
use super::{
    Aside, Binding, Changed, Destinations, Named, Review, SignIn, Through, Unoffered, Version,
    differences::{self, Difference, MOST},
    facts, same_value,
};
use crate::{
    compare, installed_kinds,
    kinds::{Destination, Held, Recalled, Then, located, started},
    output,
    service::carry::{self, Fate},
    text,
};
use openbindings::ConformantDocument;
use std::collections::{BTreeMap, BTreeSet};

/// A line of a review.
struct Line {
    text: String,
    /// Whether all of the text is shown, since each part of it can be the one
    /// that a person decides by. It is cut at a length otherwise.
    whole: bool,
    /// The commands that it is of. They come after what is said, so that no
    /// name can push that out, and are cut at a length.
    names: String,
    /// Set for an operation whose calls can use a stored sign-in, to what a
    /// person chose for them. The line then says so at its end.
    signs_in: Option<Vec<String>>,
}
impl Line {
    fn of(named: &Named, text: String) -> Self {
        Self {
            names: self::names(named),
            signs_in: named.signs_in.clone(),
            ..text.into()
        }
    }
    fn whole(self) -> Self {
        let whole = true;
        Self { whole, ..self }
    }
    fn shown(&self) -> String {
        let mut shown = match self.whole {
            true => self.text.clone(),
            false => text::short_line(&self.text).into_owned(),
        };
        shown.push_str(&text::short_line(&self.names));
        if let Some(chosen) = &self.signs_in {
            shown.push_str(". It can use a sign-in you gave");
            shown.push_str(&with(chosen));
        }
        shown
    }
}
impl From<String> for Line {
    fn from(text: String) -> Self {
        Self {
            text,
            whole: false,
            names: String::new(),
            signs_in: None,
        }
    }
}
/// The lines of a review that say one kind of thing.
pub(crate) struct Lines {
    /// What they are of, after a number of them.
    of: &'static str,
    /// Whether all are shown, since each is for a person to decide.
    whole: bool,
    all: Vec<Line>,
}
impl Lines {
    fn some(of: &'static str, all: impl IntoIterator<Item = impl Into<Line>>) -> Self {
        let (whole, all) = (false, all.into_iter().map(Into::into).collect());
        Self { of, whole, all }
    }
    fn each(of: &'static str, all: impl IntoIterator<Item = impl Into<Line>>) -> Self {
        let whole = true;
        Self {
            whole,
            ..Self::some(of, all)
        }
    }
    /// All of what a person decides, and the first of the others with a count
    /// of the rest.
    pub fn shown(&self) -> Vec<String> {
        let all: Vec<_> = self.all.iter().map(Line::shown).collect();
        if self.whole {
            return all;
        }
        let shown = output::capped(&all, |left| {
            let rest = &self.all[self.all.len() - left..];
            let signing = match rest.iter().filter(|line| line.signs_in.is_some()).count() {
                0 => String::new(),
                some => format!(
                    ", {} of which can use a sign-in you gave",
                    text::grouped(some)
                ),
            };
            format!("and {} more {}{signing}", text::grouped(left), self.of)
        });
        shown.into_owned()
    }
}
/// How many lines there are of what a person decides, where they are too many
/// to see at once.
#[cfg(test)]
pub(in crate::install) fn many(all: &[Lines]) -> impl Iterator<Item = String> {
    (all.iter())
        .filter(|lines| lines.whole && lines.all.len() > output::SHOWN)
        .map(|lines| format!("{} {}", text::grouped(lines.all.len()), lines.of))
}
/// What a person chose, at the end of a sentence.
fn with(chosen: &[String]) -> String {
    match chosen {
        [] => String::new(),
        chosen => format!(", with {}", text::series(chosen, "and")),
    }
}
/// Names in a sentence with `last` before the last one, or the first of many
/// and how many more there are.
fn some(names: &[String], last: &str) -> String {
    let (first, more) = output::shown_items(names);
    match first.split_last() {
        Some((end, start)) if more == 0 && !start.is_empty() => {
            format!("{}{last}{end}", start.join(", "))
        }
        _ if more == 0 => first.concat(),
        _ => format!("{} and {} more", first.join(", "), text::grouped(more)),
    }
}

/// What a review finds between two versions, in words. `of_document` is what else
/// there is to say of the document, `kind_data` what ob says of the data of its
/// kinds, and `shows` the command that shows the later version whole.
pub(super) fn lines(
    review: &Review,
    (before, after): (&Version, &Version),
    shows: &str,
    of_document: Vec<String>,
    kind_data: Option<String>,
) -> Vec<Lines> {
    let documents @ (old, new) = (&before.document, &after.document);
    let builtins = installed_kinds::builtins();
    let kinds = Kinds {
        recalled: &|was, is| facts::recalled(&builtins, documents, (was, is)),
        was: &|binding| facts::call_name(&builtins, old, binding),
        is: &|binding| facts::call_name(&builtins, new, binding),
        used: &|operation| after.used.get(operation).cloned(),
    };
    let of_document = Lines::each("lines about the document itself", of_document);
    let mut lines = told(review, &kinds, of_document, shows);
    let compared = callers(review, old, new);
    lines.push(Lines::some("lines about inputs and outputs", compared));
    // A sign-in that stays as it is is no change.
    let as_before = |sign_in: &SignIn| {
        sign_in.fate == Fate::Same && self::sign_in(sign_in).len() == 1 + chosen(sign_in).len()
    };
    let same = review.sign_ins.iter().all(as_before);
    let of_same = review.sign_ins.iter().map(|one| self::sign_in(one).len());
    let of_same = if same { of_same.sum() } else { 0 };
    if lines.iter().map(|lines| lines.all.len()).sum::<usize>() == of_same {
        let same = match same_value(old, new) {
            true => "it says the same in other bytes",
            false => "nothing that ob calls differs",
        };
        let same = [same.to_owned()];
        lines.insert(0, Lines::each("lines about the document itself", same));
    }
    let aside: Vec<_> = review.aside.iter().map(aside).collect();
    let aside = (!aside.is_empty())
        .then(|| format!("changes what no call uses: {}", some(&aside, " and ")));
    lines.push(Lines::some("changed parts", aside));
    lines.push(Lines::some("lines about the data of its kinds", kind_data));
    lines
}

fn aside(aside: &Aside) -> String {
    let of = format!("the {} {}", aside.of, text::excerpt(&aside.key));
    match &aside.member {
        Some(member) => format!("{} of {of}", text::excerpt(member)),
        None => of,
    }
}

/// The commands that lead to an operation, after what is said of it.
fn names(named: &Named) -> String {
    if named.commands.is_empty() {
        return String::new();
    }
    let names: Vec<_> = (named.commands.iter())
        .map(|name| text::cut(name))
        .collect();
    format!(" ({})", some(&names, ", "))
}

/// What the lines about calls ask of the kinds of both versions.
struct Kinds<'a> {
    /// What became of the call of the first binding, which is the second now.
    recalled: &'a dyn Fn(&str, &str) -> Option<Recalled>,
    /// What a binding called before, and what one calls now.
    was: &'a dyn Fn(&str) -> Option<String>,
    is: &'a dyn Fn(&str) -> Option<String>,
    /// The binding that calls of an operation use now, if ob knows it.
    used: &'a dyn Fn(&str) -> Option<String>,
}

/// The review in words, with what matters most first: names and operations that
/// do something else now, while a sign-in that a person gave stays in use.
fn told(review: &Review, kinds: &Kinds<'_>, of_document: Lines, shows: &str) -> Vec<Lines> {
    let calls = |operation: &str| {
        let calls = (kinds.used)(operation).and_then(|binding| (kinds.is)(&binding));
        calls.map_or_else(String::new, |calls| format!(", which calls {calls}"))
    };
    let moved = review.moved.iter().map(|moved| {
        let was = text::excerpt(&moved.was);
        let is = text::excerpt(&moved.is.operation);
        let calls = calls(&moved.is.operation);
        let line = match &moved.is.commands[..] {
            // It is the name that a call gives.
            [] => format!("a name of {was} now means {is}, another operation{calls}"),
            _ => format!("calls {is} now{calls}, and not {was}"),
        };
        Line::of(&moved.is, line)
    });
    let followed = review.followed.iter().map(|followed| {
        format!(
            "{} follows {}, which is {} now",
            text::cut(&followed.command),
            text::excerpt(&followed.was),
            text::excerpt(&followed.is)
        )
    });
    let without = review.without.iter().map(|command| {
        format!(
            "{} stays and leads to nothing, since {} is gone",
            text::cut(&command.name),
            text::excerpt(&command.operation)
        )
    });
    let key = |named: &Named| text::excerpt(&named.operation);
    let added = review.added.iter().map(|added| {
        let calls = calls(&added.operation);
        Line::of(added, format!("adds {}{calls}", key(added)))
    });
    let nameless = (review.nameless.iter()).map(|(name, was)| {
        let (name, was) = (text::excerpt(name), text::excerpt(was));
        format!("{name} is no longer a name of {was}")
    });
    // No call of these is left that could use a sign-in.
    let of_none = |named: &Named, text: String| Line {
        signs_in: None,
        ..Line::of(named, text)
    };
    let gone =
        (review.gone.iter()).map(|gone| of_none(gone, format!("no longer has {}", key(gone))));
    let unavailable = review.unavailable.iter().map(|one| {
        let before = match one.before {
            true => ", which it could before",
            false => "",
        };
        let why = text::visible(&one.why);
        of_none(
            &one.is,
            format!("ob cannot call {}{before}: {why}", key(&one.is)),
        )
    });
    // The name and the version are said where the document's own claims are.
    let parts: Vec<_> = (review.parts.iter())
        .filter(|part| !matches!(&***part, "name" | "version"))
        .map(|part| text::excerpt(part))
        .collect();
    let parts = (!parts.is_empty()).then(|| format!("changes {}", some(&parts, " and ")));
    let destinations = review.destinations.iter().flat_map(destination);
    let sign_ins = review.sign_ins.iter().flat_map(sign_in);
    let stops = |operation: &str, binding: &str| {
        (review.sign_ins.iter()).any(|one| one.sends_none_through(operation, binding))
    };
    let (rebound, sources) = changed(&review.changed, kinds, stops, shows);
    let of_use = |line: &Line| line.signs_in.is_some();
    let (signed, moved): (Vec<_>, Vec<_>) = moved.partition(of_use);
    let (called, rebound): (Vec<_>, Vec<_>) = rebound.into_iter().partition(of_use);
    let signed = signed.into_iter().chain(called);
    vec![
        Lines::each("changed commands that can use a sign-in you gave", signed),
        of_document,
        Lines::each("names that mean another operation now", moved),
        Lines::each("operations called in another way", rebound),
        Lines::some("changed sources", sources),
        Lines::each("new destinations", destinations),
        Lines::each("lines about sign-ins", sign_ins),
        Lines::some("commands that follow their operation", followed),
        Lines::some("commands that lead to nothing", without),
        Lines::some("new operations", added),
        Lines::some("operations that are gone", gone),
        Lines::some("names that are gone", nameless),
        Lines::some("operations that ob cannot call", unavailable),
        Lines::some("changed parts", parts),
    ]
}

/// Each operation whose calls differ, as its kind says it, or else by what
/// differs in its bindings, and then each changed source with those that use it.
fn changed(
    changed: &[Changed],
    kinds: &Kinds<'_>,
    stops: impl Fn(&str, &str) -> bool,
    shows: &str,
) -> (Vec<Line>, Vec<String>) {
    let recalled = kinds.recalled;
    let mut lines = vec![];
    let mut using: BTreeMap<(bool, &str), BTreeSet<String>> = BTreeMap::new();
    let mut untold = vec![];
    for changed in changed {
        let is = text::excerpt(&changed.is.operation);
        let of = match changed.was == changed.is.operation {
            true => is.clone(),
            false => format!("{is} (before: {})", text::excerpt(&changed.was)),
        };
        for binding in &changed.bindings {
            let data = rebound(binding, shows);
            let was = binding.before.as_ref().unwrap_or(&binding.key);
            let line = match recalled(was, &binding.key) {
                Some(Recalled::Other(words)) => format!("{of} {words}: {data}"),
                Some(Recalled::Same) => format!("sends the same for {of} as before: {data}"),
                Some(Recalled::Untold) => {
                    format!("ob cannot tell what is different for {of}: {data}")
                }
                None => format!(
                    "calls {of} in another way: {}{data}",
                    becomes(binding, kinds)
                ),
            };
            let mut line = Line::of(&changed.is, line).whole();
            // Through this one a call stops, or goes on without a login.
            if stops(&changed.is.operation, &binding.key) {
                line.signs_in = None;
            }
            lines.push(line);
        }
        for (source, bindings) in &changed.sources {
            for said in bindings.iter().filter_map(|(was, is)| recalled(was, is)) {
                match said {
                    Recalled::Other(words) => {
                        let line = Line::of(&changed.is, format!("{of} {words}"));
                        lines.push(line.whole());
                    }
                    Recalled::Untold if !untold.contains(&of) => untold.push(of.clone()),
                    _ => {}
                }
            }
            let using = using
                .entry((changed.is.signs_in.is_none(), source))
                .or_default();
            using.insert(is.clone());
        }
    }
    let sources = using.into_iter().map(|((_, source), operations)| {
        let operations: Vec<_> = operations.into_iter().collect();
        format!(
            "changes the source {}, which {} {}",
            text::excerpt(source),
            some(&operations, " and "),
            if operations.len() == 1 { "uses" } else { "use" },
        )
    });
    let untold = (!untold.is_empty()).then(|| {
        let untold = some(&untold, " and ");
        format!("ob cannot tell whether these are still called the same: {untold}")
    });
    (lines, sources.chain(untold).collect())
}
/// What a binding called and what it calls, where the kind has names for both
/// that differ. Two long ones may not, and the binding's data then says it.
fn becomes(binding: &Binding, kinds: &Kinds<'_>) -> String {
    let before = binding.before.as_ref().unwrap_or(&binding.key);
    let was = binding.was.as_ref().and_then(|_| (kinds.was)(before));
    let is = (binding.is.as_ref()).and_then(|_| (kinds.is)(&binding.key));
    match (was, is) {
        (Some(was), Some(is)) if was != is => format!("{was} becomes {is}; "),
        (None, Some(is)) if binding.was.is_none() => format!("{is} is new; "),
        (Some(was), None) if binding.is.is_none() => format!("{was} is gone; "),
        _ => String::new(),
    }
}
/// How one binding differs from what it was, or from the one that a call used
/// before. Each place is there, and those that say most in the least words come
/// first, so that nothing long or deep can push them out.
fn rebound(binding: &Binding, shows: &str) -> String {
    let key = text::excerpt(&binding.key);
    let view = openbindings::JsonValue::view;
    let (was, is) = (
        binding.was.as_ref().map(view),
        binding.is.as_ref().map(view),
    );
    let is_new = was.is_none();
    if is.is_none() {
        return format!("the binding {key} is gone");
    }
    let found = differences::between(was, is);
    // One that has no earlier one to compare it with is told without its input.
    let input = |one: &&Difference<'_>| is_new && one.is_in(&["data", "input"]);
    let (said, cut) = places(found.iter().filter(|one| !input(one)), is_new, MOST);
    let mut line = match (&binding.before, is_new) {
        (Some(before), _) => {
            format!("the binding {key}, in place of {},", text::excerpt(before))
        }
        (None, true) => format!("the binding {key} is new and"),
        (None, false) => format!("the binding {key}"),
    };
    match said.is_empty() {
        true => line.push_str(" has the same data"),
        false => line.push_str(&format!(" has {}", said.join("; "))),
    }
    if is_new || cut {
        let part = text::shell(&format!("bindings/{}", binding.key)).into_owned();
        line.push_str(&format!(
            "; {shows} {} shows it whole",
            text::visible(&part)
        ));
    }
    line
}
/// These differences in words, and whether one of them is cut short.
fn places<'a>(
    found: impl Iterator<Item = &'a Difference<'a>>,
    is_new: bool,
    most: usize,
) -> (Vec<String>, bool) {
    let mut found: Vec<_> = (found.filter_map(|one| Place::of(one, is_new, most))).collect();
    found.sort_by_key(|place| (place.aside, place.depth, place.said.chars().count()));
    let mut cut = found.iter().any(|place| place.cut);
    let (aside, places): (Vec<_>, Vec<_>) = found.into_iter().partition(|place| place.aside);
    let mut said: Vec<_> = places.into_iter().map(|place| place.said).collect();
    let (first, more) = output::shown_items(&aside);
    said.extend(first.iter().map(|place| place.said.clone()));
    if more > 0 {
        cut = true;
        said.push(format!(
            "{} more that begin with \"x-\"",
            text::grouped(more)
        ));
    }
    (said, cut)
}
/// A binding in words, for a question about a call through it.
pub(crate) struct Told {
    /// What is not as it was. Empty if there is nothing to compare it with.
    pub differs: Vec<String>,
    /// The rest of what it has.
    pub has: Vec<String>,
    /// Whether a part of it is left out.
    pub cut: bool,
}
/// The most of one value in that question. What a person cannot see there can be
/// what matters, and whoever published it can pad it.
const MOST_ASKED: usize = 2_000;
/// The same as [`rebound`] for a call outside an update. All that the binding
/// fixes is told, but for the `named` members of its data, which the name of the
/// call tells. If the call had the `same_name` before, that says nothing of them.
pub(crate) fn binding_told(
    was: Option<openbindings::JsonRef<'_>>,
    is: openbindings::JsonRef<'_>,
    (named, same_name): (&[&str], bool),
) -> Told {
    // The name of a call holds no more of a member than that.
    let is_named = |one: &Difference<'_>| {
        named.iter().any(|name| one.is_in(&["data", name])) && !one.now(MOST).1
    };
    let differ = was.map_or_else(Vec::new, |was| differences::between(Some(was), Some(is)));
    let all = differences::between(None, Some(is));
    let differs = |one: &Difference<'_>| differ.iter().any(|other| other.at == one.at);
    let rest = all.iter().filter(|one| {
        let is_data = one.is_in(&["data"]) || was.is_none() && !one.is_in(&["source"]);
        is_data && !is_named(one) && !differs(one)
    });
    let changed = (differ.iter()).filter(|one| same_name || !is_named(one));
    let (differs, cut) = places(changed, false, MOST_ASKED);
    let (has, also) = places(rest, true, MOST_ASKED);
    Told {
        differs,
        has,
        cut: cut || also,
    }
}
/// One place in a binding, in words.
struct Place {
    said: String,
    depth: usize,
    /// Whether it is a member that only its author gives a meaning.
    aside: bool,
    cut: bool,
}
impl Place {
    /// None for what is said elsewhere, the operation, whose line this is, and for
    /// what is there for a reader.
    fn of(difference: &Difference<'_>, is_new: bool, most: usize) -> Option<Self> {
        let at: Vec<_> = difference.at.iter().map(String::as_str).collect();
        let name = match &at[..] {
            ["operation" | "description", ..] => return None,
            ["source"] => "its source".to_owned(),
            ["data", _, ..] => difference.place(1),
            _ => difference.place(0),
        };
        let (value, cut) = match is_new {
            true => difference.now(most),
            false => difference.said(most),
        };
        let own = if at[0] == "data" { &at[1..] } else { &at[..] };
        let begins = |name: &&str| name.trim_start_matches('"').starts_with("x-");
        Some(Self {
            said: format!("{name} {value}"),
            depth: own.len(),
            aside: own.first().is_some_and(begins),
            cut,
        })
    }
}

fn destination(found: &Destinations) -> Vec<String> {
    let source = text::excerpt(&found.source);
    let mut lines: Vec<_> = (found.new.iter())
        .map(|to| match to {
            Destination::Program { name, file, with } => {
                let file = located(file.as_deref());
                format!(
                    "starts a program it did not: {}, {file}, for the source {source}",
                    started(name, with)
                )
            }
            Destination::Address(address) => format!(
                "calls an address it did not: {}, for the source {source}",
                address.shown
            ),
            Destination::SignIn(address) => format!(
                "signs in at a place it did not: {}, for the source {source}",
                address.shown
            ),
            Destination::UnreadSignIn(at) => format!(
                "ob cannot tell every place to sign in for the source {source}: it cannot read the sign-in at {} of the description",
                at.shown
            ),
        })
        .collect();
    if found.untold {
        lines.push(format!("ob cannot tell where the source {source} leads"));
    }
    lines
}

/// The sign-in stored for a source, in a sentence.
fn which(sign_in: &SignIn) -> String {
    let source = text::excerpt(&sign_in.source);
    match (sign_in.fate, &sign_in.stored) {
        (Fate::Again, Some(_)) => format!(
            "a sign-in is already stored for the source {source} as this version has it, and"
        ),
        (_, Some(_)) => format!("the sign-in for the source {source}"),
        (_, None) => format!("a sign-in for the source {source}, if one is stored,"),
    }
}
fn sign_in(sign_in: &SignIn) -> Vec<String> {
    let source = text::excerpt(&sign_in.source);
    let which = which(sign_in);
    let words = (sign_in.stored.as_ref()).and_then(|stored| stored.held.as_ref());
    // A new key helps only where a call takes that login.
    let needs = |held: &Held| match !sign_in.idle && sign_in.lacks_one(held) {
        true => "; that login needs a new key",
        false => "",
    };
    let needs = words.map_or("", needs);
    let words = with(words.map_or(&[][..], |held| &held.chosen)) + needs;
    let going: Vec<_> = (sign_in.credentials.iter())
        .filter(|one| one.not.is_none())
        .collect();
    let none = going.is_empty() && (!sign_in.credentials.is_empty() || sign_in.only_chooses());
    let mut lines = vec![];
    match sign_in.fate {
        _ if sign_in.idle => {
            lines.push(format!(
                "{which} is kept{words}, and no call uses it until you choose again"
            ));
        }
        Fate::Untold if !words.is_empty() && sign_in.choices_go_on() => {
            lines.push(format!("the source {source} is still called{words}"));
        }
        Fate::Same | Fate::Checked if !none && !needs.is_empty() => {
            lines.push(format!("{which} is kept{words}"));
        }
        Fate::Checked if sign_in.stored.is_none() => lines.push(format!(
            "{which} stays in use where this version sends it as before, and nowhere else"
        )),
        Fate::Same | Fate::Checked | Fate::Again if none && !words.is_empty() => {
            lines.push(format!("the source {source} is still called{words}"));
        }
        Fate::Same | Fate::Checked if none => {}
        Fate::Same => lines.push(format!("{which} stays as it is{words}")),
        // What the kind cannot read is not used.
        Fate::Checked if !sign_in.choices_go_on() || !sign_in.is_any() => {}
        Fate::Checked | Fate::Again => {
            let renews = (sign_in.stored.iter().flat_map(|stored| &stored.renews))
                .any(|at| going.iter().any(|one| at.starts_with(&one.at)));
            let renews = if renews { ", also to renew itself" } else { "" };
            let only = match sign_in.open {
                true => ", for the places it was given for only",
                false => "",
            };
            let asks: Vec<_> = (sign_in.asks.iter())
                .map(|origin| text::visible(origin).into_owned())
                .collect();
            let asks = match &asks[..] {
                [] => String::new(),
                asks => format!("; ob will ask for one for {}", some(asks, " and ")),
            };
            lines.push(format!("{which} stays in use{renews}{words}{only}{asks}"));
        }
        _ => {}
    }
    lines.extend(
        sign_in
            .unoffered
            .iter()
            .filter(|it| it.before)
            .map(unoffered),
    );
    lines.extend(left(sign_in));
    if !sign_in.choices_go_on() {
        return lines;
    }
    let resent = sign_in.resent.iter().map(|one| &one.credential);
    let scoped = sign_in.scopes.iter().map(|one| &one.credential);
    let held = sign_in.credentials.iter().map(|one| &one.name);
    let alike = text::Alike::logins(resent.chain(scoped).chain(held).map(String::as_str));
    lines.extend(sign_in.resent.iter().map(|resent| {
        let sends = format!(
            "sends {}{} of the source {source} {}",
            text::excerpt(&text::login_name(&resent.credential)),
            alike.mark(&resent.credential),
            resent.is
        );
        match &resent.was {
            Some(was) => format!("{sends}, and not {was}"),
            None => format!("{sends}, and did not send it"),
        }
    }));
    lines.extend(
        sign_in
            .scopes
            .iter()
            .map(|scopes| scopes.said(&sign_in.source, &alike)),
    );
    lines.extend(chosen(sign_in));
    lines
}
/// A choice that was offered and is not now, and what the calls do then.
fn unoffered(one: &Unoffered) -> String {
    let name = |it: &Through| match &it.binding {
        None => text::excerpt(&it.operation),
        Some(binding) => format!(
            "{} through the binding {}",
            text::excerpt(&it.operation),
            text::excerpt(binding)
        ),
    };
    let names: Vec<_> = one.calls.iter().map(name).collect();
    let (calls, said) = (some(&names, " and "), &one.said);
    match one.then {
        Then::Stops => format!("{said}; a call stops until you choose again: {calls}"),
        Then::NoLogin => format!(
            "{said}; as long as nothing is stored for another login, a call goes on without one: {calls}"
        ),
        Then::Stays => format!("{said}; a call still goes to the one you gave: {calls}"),
    }
}
/// Each choice for one operation that goes on, which goes before the one for
/// all of the source.
fn chosen(sign_in: &SignIn) -> Vec<String> {
    (sign_in.chosen.iter())
        .filter(|chosen| chosen.goes_on && sign_in.choices_go_on())
        .filter(|chosen| !sign_in.sends_none(&chosen.operation))
        .map(|chosen| {
            let operation = text::excerpt(&chosen.operation);
            let words = text::series(&chosen.held.chosen, "and");
            let needs = match sign_in.lacks_one(&chosen.held) {
                true => "; that login needs a new key",
                false => "",
            };
            format!("calls {operation} with {words}{needs}")
        })
        .collect()
}
/// What does not go on of what is stored, and why.
pub(in crate::install) fn left(sign_in: &SignIn) -> Vec<String> {
    let source = text::excerpt(&sign_in.source);
    let end = match sign_in.fate {
        Fate::OtherKind | Fate::NoSource if !sign_in.is_of_file => "is deleted",
        _ => "is not used",
    };
    let left = carry::left(sign_in.fate, sign_in.stored.as_ref(), &sign_in.credentials);
    let mut lines: Vec<_> = (left.into_iter())
        .map(|(credential, why)| match credential {
            // What a person chose is named, where it does not go on either.
            None if !sign_in.choices_go_on() => {
                let held = (sign_in.stored.as_ref()).and_then(|stored| stored.held.as_ref());
                let words = with(held.map_or(&[][..], |held| &held.chosen));
                let comma = if words.is_empty() { "" } else { "," };
                format!("{}{words}{comma} {end}: {why}", which(sign_in))
            }
            None => format!("{} {end}: {why}", which(sign_in)),
            Some(one) => {
                format!("the sign-in {one} of the source {source} {end}: {why}")
            }
        })
        .collect();
    let choices = (sign_in.chosen.iter())
        .filter(|chosen| !chosen.goes_on || !sign_in.choices_go_on())
        .map(|chosen| {
            let operation = text::excerpt(&chosen.operation);
            let words = text::series(&chosen.held.chosen, "and");
            match sign_in.choices_go_on() {
                true => format!(
                    "{words} for {operation} is not kept: it does not call the source {source} now"
                ),
                false => format!("{words} for {operation} {end} either"),
            }
        });
    lines.extend(choices);
    lines
}

/// What the inputs and outputs of the operations that stay are now, as compat
/// reports it, for those that can differ.
fn callers(review: &Review, old: &ConformantDocument, new: &ConformantDocument) -> Vec<String> {
    let schemas = review.parts.iter().any(|part| part == "schemas");
    let described = |key: &str| review.described.iter().any(|it| it.operation == key);
    if !schemas && review.described.is_empty() {
        return vec![];
    }
    let side = |document: &ConformantDocument, name: &str| {
        compare::Side::new(document.clone(), name.into(), name.into(), "<obi>")
    };
    let (saved, read) = (side(old, "the saved version"), side(new, "the new version"));
    let rows = match compare::replaced(&saved, &read) {
        Ok(rows) => rows,
        Err(why) => {
            return vec![format!(
                "ob cannot compare the inputs and outputs: {}",
                text::visible(&why)
            )];
        }
    };
    let rows: Vec<_> = (rows.into_iter())
        .filter(|(key, _)| schemas || described(key))
        .collect();
    // What an operation takes and gives can be the same, and a call still does
    // something else or none is left.
    let mut differ: BTreeSet<_> = review.fewer.iter().collect();
    differ.extend(review.changed.iter().map(|it| &it.is.operation));
    let stopped = review.unavailable.iter().filter(|it| it.before);
    differ.extend(stopped.map(|it| &it.is.operation));
    // One that calls others can do something else as soon as one of them does.
    let any = !(differ.is_empty() && review.moved.is_empty());
    let builtins = installed_kinds::builtins();
    let calls_others = |key: &str| {
        let operation = new.operation(key);
        operation.is_some_and(|it| {
            it.bindings().iter().any(|binding| {
                let provider = builtins.for_invoke(&binding.source().kind());
                provider.is_some_and(|provider| provider.makes_calls())
            })
        })
    };
    let (other, compatible): (Vec<_>, Vec<_>) = (review.described.iter())
        .map(|it| &it.operation)
        .filter(|it| !rows.iter().any(|(key, _)| key == *it))
        .partition(|it| differ.contains(it) || any && calls_others(it));
    let some = |all: &[&String]| {
        let all: Vec<_> = all.iter().map(|key| text::excerpt(key)).collect();
        some(&all, " and ")
    };
    let mut lines: Vec<_> = (rows.iter())
        .flat_map(|(key, lines)| {
            lines
                .iter()
                .map(move |line| format!("{}: {}", text::excerpt(key), text::visible(line)))
        })
        .collect();
    if !other.is_empty() {
        lines.push(format!("describes {} in another way", some(&other)));
    }
    if !compatible.is_empty() {
        lines.push(format!(
            "describes {} in another way, and what worked still does",
            some(&compatible)
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        install::review::Chosen,
        service::carry::{Credential, Stored, Why},
    };
    use serde_json::{Value, json};

    /// Those that a person decides are all there, and their number is first.
    #[test]
    fn many_lines_of_one_kind_are_counted() {
        let lines = || (0..3_000).map(|at| format!("line {at}"));
        let signs_in = lines().map(|text| Line {
            signs_in: Some(vec![]),
            ..text.into()
        });
        let shown = Lines::some("new operations", signs_in).shown();
        assert_eq!(shown[9], "line 9. It can use a sign-in you gave");
        let more = "and 2,990 more new operations, 2,990 of which can use a sign-in you gave";
        assert_eq!((shown.len(), &*shown[10]), (11, more));
        let eleven = Lines::some("x", vec![String::new(); 11]);
        let eleven = eleven.shown();
        assert_eq!(eleven.len(), 11);
        let some = [Lines::some("new operations", lines())];
        assert_eq!(many(&some).count(), 0);
        let each = [Lines::each("new destinations", lines())];
        assert_eq!(each[0].shown().len(), 3_000);
        assert_eq!(many(&each).collect::<Vec<_>>(), ["3,000 new destinations"]);
    }

    /// How long a line is is measured as it is shown, and what a call can do
    /// is still there after a long one.
    #[test]
    fn a_long_line_is_cut() {
        let name = text::excerpt(&"\u{202e}".repeat(3_000));
        assert_eq!(name.len(), 2 + 120 + "... (3,000 characters)".len());
        let line = || Line {
            signs_in: Some(vec!["the login \"a\" that you chose".into()]),
            ..Line::from("x".repeat(36_000))
        };
        let end = "x... (35,500 more characters). It can use a sign-in you gave, with the login \"a\" that you chose";
        assert!(line().shown().ends_with(end) && line().shown().len() < 650);
        // What each part of is for a person to decide is all there, and names
        // come after it.
        let whole = Line {
            names: "n".repeat(3_000),
            ..line().whole()
        };
        let shown = whole.shown();
        assert!(shown.starts_with(&"x".repeat(36_000)) && shown.len() < 36_700);
        assert!(shown.contains("n... (2,500 more characters). It can use"));
        // The host of an address is there to read, also with other characters.
        let host = format!("https://{}.test", "a".repeat(240));
        assert_eq!(
            openbindings_cli::text::address_excerpt(&host),
            format!("\"{host}\"")
        );
    }

    /// A sign-in for `api` with the credentials `key` and `more`, each with why
    /// it does not go on, and a login for the source and for `list`.
    fn stored(fate: Fate, not: [Option<Why>; 2], login: bool) -> SignIn {
        let held = |login: &str| Held {
            choices: vec!["/login".into()],
            chosen: vec![format!("the login \"{login}\" that you chose")],
            ..Held::default()
        };
        let credentials = ["key", "more"].into_iter().zip(not);
        SignIn {
            source: "api".into(),
            fate,
            is_of_file: false,
            stored: Some(Stored {
                held: Some(if login {
                    held("admin")
                } else {
                    Held::default()
                }),
                chosen: BTreeMap::new(),
                renews: vec!["/key/token".into()],
            }),
            credentials: credentials
                .map(|(name, not)| Credential {
                    at: format!("/{name}"),
                    name: name.into(),
                    origin: Some("https://a".into()),
                    not,
                })
                .collect(),
            asks: Default::default(),
            open: false,
            chosen: (["list", "add"].into_iter().zip([true, false]))
                .filter(|_| login)
                .map(|(operation, goes_on)| Chosen {
                    operation: operation.into(),
                    held: held("user"),
                    goes_on,
                })
                .collect(),
            resent: vec![],
            scopes: vec![],
            unoffered: vec![],
            idle: false,
        }
    }
    const WHICH: &str = "the sign-in for the source \"api\"";

    /// What a person chose is a part of what is shown, for the source and for
    /// an operation, and also where it is not kept.
    #[test]
    fn a_stored_choice_is_told() {
        let with = "with the login \"admin\" that you chose";
        let list = "calls \"list\" with the login \"user\" that you chose".to_owned();
        let add = "the login \"user\" that you chose for \"add\" is not kept: it does not call the source \"api\" now".to_owned();
        let mut going = stored(Fate::Checked, [None, None], true);
        going.asks.insert("https://b".into());
        let renews = "also to renew itself";
        let first =
            format!("{WHICH} stays in use, {renews}, {with}; ob will ask for one for https://b");
        assert_eq!(sign_in(&going), [first, add.clone(), list.clone()]);
        let same = stored(Fate::Same, [None, None], true);
        let first = format!("{WHICH} stays as it is, {with}");
        assert_eq!(sign_in(&same), [first, add.clone(), list.clone()]);
        // The choice of a login is none of the credentials.
        let address = || Some(Why::InAddress);
        let none = stored(Fate::Checked, [address(), address()], true);
        let called = format!("the source \"api\" is still called, {with}");
        let not = format!(
            "{WHICH} is not used: it would be sent in an address, which services often keep"
        );
        assert_eq!(sign_in(&none), [called, not, add.clone(), list.clone()]);
        // A credential that the kind cannot place stays behind, and a choice does
        // not: the calls would else go on with a default.
        let unread = || Some(Why::Unread);
        let untold = sign_in(&stored(Fate::Untold, [unread(), unread()], true));
        let not =
            format!("{WHICH} is not used: ob cannot tell whether it would be sent in an address");
        assert_eq!(
            untold,
            [
                format!("the source \"api\" is still called, {with}"),
                not,
                add,
                list
            ]
        );
        // Where no choice goes on, each is named.
        let gone = sign_in(&stored(Fate::Unbound, [None, None], true));
        assert_eq!(
            gone[0],
            format!(
                "{WHICH}, {with}, is not used: ob cannot tell whether it would go where it did, and nowhere else"
            )
        );
        let list = "the login \"user\" that you chose for \"list\" is not used either";
        assert!(gone.contains(&list.to_owned()), "{gone:?}");
    }

    /// An earlier update can have deleted the key and kept the chosen login.
    #[test]
    fn a_login_without_any_key_is_no_sign_in() {
        for fate in [Fate::Same, Fate::Checked, Fate::Again] {
            let mut left = stored(fate, [None, None], true);
            left.credentials.clear();
            left.chosen.clear();
            let held = left.stored.as_mut().unwrap().held.as_mut().unwrap();
            held.login = Some(vec!["key".into()]);
            let called =
                "the source \"api\" is still called, with the login \"admin\" that you chose";
            assert_eq!(sign_in(&left), [called]);
        }
    }

    /// A login whose key stays behind is not said to be of use.
    #[test]
    fn a_chosen_login_without_its_key_is_told() {
        for (name, needs) in [("key", true), ("more", false)] {
            let mut found = stored(Fate::Checked, [Some(Why::InAddress), None], true);
            let login = Some(vec![name.to_owned()]);
            found.stored.as_mut().unwrap().held.as_mut().unwrap().login = login.clone();
            found.chosen[0].held.login = login;
            let lines = sign_in(&found);
            let end = "with the login \"admin\" that you chose";
            let first = match needs {
                true => format!("{WHICH} is kept, {end}; that login needs a new key"),
                false => format!("{WHICH} stays in use, {end}"),
            };
            assert_eq!(lines[0], first);
            let list = lines.iter().find(|line| line.starts_with("calls \"list\""));
            assert_eq!(
                list.unwrap().ends_with("; that login needs a new key"),
                needs
            );
            // No new key helps where no call takes that login.
            found.idle = true;
            let kept =
                format!("{WHICH} is kept, {end}, and no call uses it until you choose again");
            assert_eq!(sign_in(&found)[0], kept);
        }
    }

    /// A call that will stop is not said to have a login.
    #[test]
    fn a_choice_that_is_not_offered_is_told() {
        let mut found = stored(Fate::Checked, [None, None], true);
        let said = "the kept login is \"user\", but the new description offers \"admin\"";
        let one = |then, before| Unoffered {
            said: said.into(),
            then,
            before,
            calls: ["list", "find"]
                .map(|it| Through {
                    operation: it.into(),
                    binding: None,
                })
                .into(),
        };
        found.unoffered = vec![one(Then::Stops, true)];
        let calls = "\"list\" and \"find\"";
        let stops = format!("{said}; a call stops until you choose again: {calls}");
        let lines = sign_in(&found);
        assert_eq!(lines[1], stops);
        assert!(!lines.iter().any(|line| line.starts_with("calls \"list\"")));
        found.idle = true;
        let with = "with the login \"admin\" that you chose";
        let kept = format!("{WHICH} is kept, {with}, and no call uses it until you choose again");
        assert_eq!(sign_in(&found)[..2], [kept.clone(), stops]);
        // It was so before, which is no change.
        found.unoffered = vec![one(Then::Stops, false)];
        let lines = sign_in(&found);
        assert!(
            lines[0] == kept && !lines[1].contains("kept login"),
            "{lines:?}"
        );
        found.idle = false;
        for (then, end) in [
            (
                Then::NoLogin,
                "as long as nothing is stored for another login, a call goes on without one",
            ),
            (Then::Stays, "a call still goes to the one you gave"),
        ] {
            found.unoffered = vec![one(then, true)];
            assert_eq!(sign_in(&found)[1], format!("{said}; {end}: {calls}"));
        }
    }

    /// Each sentence is true of what the next call does.
    #[test]
    fn a_sign_in_is_told_as_it_is() {
        let said = |fate, not| sign_in(&stored(fate, not, false));
        let key = "stays in use, also to renew itself";
        assert_eq!(
            said(Fate::Checked, [None, None]),
            [format!("{WHICH} {key}")]
        );
        let some = said(Fate::Checked, [None, Some(Why::Unasked)]);
        let more = "the sign-in \"more\" for https://a of the source \"api\" is not used: no call asks for it now";
        assert_eq!(some, [format!("{WHICH} {key}"), more.to_owned()]);
        // What renews the first does not go on without it.
        let some = said(Fate::Checked, [Some(Why::OtherSignIn), None]);
        assert_eq!(some[0], format!("{WHICH} stays in use"));
        for (fate, end) in [
            (
                Fate::Unbound,
                "is not used: ob cannot tell whether it would go where it did, and nowhere else",
            ),
            (Fate::OtherKind, "is deleted: the source has another kind"),
            (Fate::NoSource, "is deleted: the source is gone"),
        ] {
            assert_eq!(said(fate, [None, None]), [format!("{WHICH} {end}")]);
        }
        let mut open = stored(Fate::Checked, [None, None], false);
        open.open = true;
        let only = "for the places it was given for only";
        assert_eq!(sign_in(&open), [format!("{WHICH} {key}, {only}")]);
        open.stored.as_mut().unwrap().held = None;
        open.credentials.clear();
        assert_eq!(
            sign_in(&open),
            [format!("{WHICH} is not used: ob cannot tell what it is")]
        );
        open.stored = None;
        let unknown = "a sign-in for the source \"api\", if one is stored, stays in use where this version sends it as before, and nowhere else";
        assert_eq!(sign_in(&open), [unknown]);
        let there =
            "a sign-in is already stored for the source \"api\" as this version has it, and";
        assert_eq!(said(Fate::Again, [None, None]), [format!("{there} {key}")]);
    }

    /// The words are the kind's, and an answer that it does not have is told
    /// apart from one that it cannot give.
    #[test]
    fn a_changed_call_is_told_in_the_words_of_its_kind() {
        let value = |method: &str| {
            let value = json!({"data": {"method": method}});
            Some(openbindings::JsonValue::from_serializable(&value).unwrap())
        };
        let named = |operation: &str, signs_in: Option<Vec<String>>| Named {
            operation: operation.into(),
            commands: vec![],
            signs_in,
        };
        let one = |recalled: Option<Recalled>| {
            let own = Changed {
                was: "list".into(),
                is: named("list", Some(vec![])),
                bindings: vec![Binding {
                    key: "b".into(),
                    before: Some("a".into()),
                    was: value("1"),
                    is: value("2"),
                }],
                sources: BTreeMap::new(),
            };
            let of_source = Changed {
                was: "add".into(),
                is: named("add", None),
                bindings: vec![],
                sources: BTreeMap::from([("api".into(), vec![("c".into(), "c".into())])]),
            };
            let (lines, sources) = changed(
                &[own, of_source],
                &Kinds {
                    recalled: &|was, is| {
                        assert!([("a", "b"), ("c", "c")].contains(&(was, is)));
                        recalled.clone()
                    },
                    was: &|_| None,
                    is: &|_| None,
                    used: &|_| None,
                },
                |_, _| false,
                "ob show new.obi",
            );
            let lines = lines.into_iter().map(|line| line.text);
            (lines.collect::<Vec<_>>(), sources)
        };
        let data = "the binding \"b\", in place of \"a\", has method \"2\", and not \"1\"";
        let source = "changes the source \"api\", which \"add\" uses".to_owned();
        let words = "now runs \"x\", and not \"y\"";
        let (lines, sources) = one(Some(Recalled::Other(words.into())));
        assert_eq!(
            lines,
            [
                format!("\"list\" {words}: {data}"),
                format!("\"add\" {words}")
            ]
        );
        assert_eq!(sources, std::slice::from_ref(&source));
        let (lines, sources) = one(Some(Recalled::Same));
        assert_eq!(
            lines,
            [format!("sends the same for \"list\" as before: {data}")]
        );
        assert_eq!(sources, std::slice::from_ref(&source));
        let (lines, sources) = one(Some(Recalled::Untold));
        assert_eq!(
            lines,
            [format!(
                "ob cannot tell what is different for \"list\": {data}"
            )]
        );
        let untold = "ob cannot tell whether these are still called the same: \"add\"".to_owned();
        assert_eq!(sources, [source.clone(), untold]);
        let (lines, sources) = one(None);
        assert_eq!(lines, [format!("calls \"list\" in another way: {data}")]);
        assert_eq!(sources, [source]);
    }

    /// A kind that has a name for each call gives both, whatever key the
    /// binding has, and the data stays beside them.
    #[test]
    fn a_changed_call_is_told_by_its_two_names() {
        let data = |of: &str| {
            Some(openbindings::JsonValue::from_serializable(&json!({"data": of})).unwrap())
        };
        let line = |before: Option<&str>, names: [Option<&str>; 2], there: [bool; 2], stops| {
            let changed = Changed {
                was: "list".into(),
                is: Named {
                    operation: "list".into(),
                    commands: vec![],
                    signs_in: Some(vec![]),
                },
                bindings: vec![Binding {
                    key: "b".into(),
                    before: before.map(str::to_owned),
                    was: data("1").filter(|_| there[0]),
                    is: data("2").filter(|_| there[1]),
                }],
                sources: BTreeMap::new(),
            };
            let kinds = Kinds {
                recalled: &|_, _| None,
                was: &|key| {
                    assert_eq!(key, before.unwrap_or("b"));
                    names[0].map(str::to_owned)
                },
                is: &|key| {
                    assert_eq!(key, "b");
                    names[1].map(str::to_owned)
                },
                used: &|_| None,
            };
            let stops = |operation: &str, binding: &str| {
                assert_eq!((operation, binding), ("list", "b"));
                stops
            };
            let (mut lines, _) = self::changed(&[changed], &kinds, stops, "ob show new.obi");
            let line = lines.remove(0);
            assert!(lines.is_empty());
            line
        };
        let (get, delete) = (Some("GET /orders"), Some("DELETE /orders"));
        let way = "calls \"list\" in another way: ";
        for before in [None, Some("a")] {
            let said = line(before, [get, delete], [true; 2], false).text;
            let start = format!("{way}GET /orders becomes DELETE /orders; the binding \"b\"");
            assert!(said.starts_with(&start), "{said}");
            assert!(said.ends_with(" has data \"2\", and not \"1\""), "{said}");
        }
        // The same name, or none, says nothing that the data does not.
        for names in [[get, get], [None, get], [get, None], [None, None]] {
            let said = line(None, names, [true; 2], false).text;
            assert!(said.starts_with(&format!("{way}the binding")), "{said}");
        }
        let said = line(None, [None, delete], [false, true], false).text;
        let start = format!("{way}DELETE /orders is new; the binding \"b\" is new");
        assert!(said.starts_with(&start), "{said}");
        let said = line(None, [get, None], [true, false], false).text;
        let gone = format!("{way}GET /orders is gone; the binding \"b\" is gone");
        assert_eq!(said, gone);
        // A login that this binding does not take is of no use to its calls.
        for stops in [false, true] {
            let line = line(None, [get, delete], [true; 2], stops);
            assert_eq!(line.signs_in.is_none(), stops);
        }
    }

    fn data_line(was: Option<Value>, is: Option<Value>) -> String {
        let value = |it: Option<Value>| {
            let it = json!({"operation": "a", "source": "api", "data": it?});
            Some(openbindings::JsonValue::from_serializable(&it).unwrap())
        };
        let binding = Binding {
            key: "b".into(),
            before: None,
            was: value(was),
            is: value(is),
        };
        rebound(&binding, "ob show new.obi")
    }

    /// Whatever a document puts beside it, the method is there, and first.
    #[test]
    fn nothing_buries_a_changed_method() {
        let members = |of: &str, count: usize, value: &str| -> serde_json::Map<String, Value> {
            let one = |at| (format!("{of}{at:04}"), json!(format!("{value}{at}")));
            (0..count).map(one).collect()
        };
        let of = |method: &str, value: &str| {
            let mut data = members("x-a", 3_000, value);
            data.insert("aaa".into(), json!({"a": {"b": members("m", 500, value)}}));
            let query = members("q", 500, value);
            data.insert("input".into(), json!({"query": query}));
            let long = format!("{}{value}", "\u{202e}".repeat(5_000));
            data.insert("path".into(), json!(long));
            data.insert("method".into(), json!(method));
            Some(Value::Object(data))
        };
        let said = data_line(of("get", "a"), of("delete", "b"));
        let first = "the binding \"b\" has method \"delete\", and not \"get\"; path \"";
        assert!(said.starts_with(first), "{said}");
        assert!(said.contains("b\" from its character "), "{said}");
        // Each input that differs is there as well.
        for at in 0..500 {
            let part = format!("; input.query.q{at:04} \"b{at}\", and not \"a{at}\"");
            assert!(said.contains(&part), "{part}: {said}");
        }
        let end = "; 2,990 more that begin with \"x-\"; ob show new.obi bindings/b shows it whole";
        assert!(said.ends_with(end), "{said}");
        // Nothing else is said where only the method differs.
        let said = data_line(of("get", "a"), of("delete", "a"));
        assert_eq!(
            said,
            "the binding \"b\" has method \"delete\", and not \"get\""
        );
    }

    /// A name in the input that begins as those of an author do is a header.
    #[test]
    fn a_changed_input_is_told() {
        let of = |scope: &str| Some(json!({"input": {"header": {"x-scope": scope}}}));
        let said = "the binding \"b\" has input.header.x-scope \"all\", and not \"one\"";
        assert_eq!(data_line(of("one"), of("all")), said);
        // A new binding has no earlier input to compare it with.
        let new = json!({"method": "delete", "path": "/x", "input": {"query": {"a": "b"}}});
        let said = "the binding \"b\" is new and has path \"/x\"; method \"delete\"; its source \"api\"; ob show new.obi bindings/b shows it whole";
        assert_eq!(data_line(None, Some(new)), said);
        assert_eq!(data_line(of("one"), None), "the binding \"b\" is gone");
        assert_eq!(
            data_line(of("one"), of("one")),
            "the binding \"b\" has the same data"
        );
    }
}
