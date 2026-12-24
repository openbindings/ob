//! `ob runtime update`: what another version of an application's document
//! would change, shown before it is saved.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, asked_about,
    commands::{eprint, mistaken, report, shown, title, utc},
    key_of, names, of_its_own, origin,
    registration::fingerprint,
    review::{Binding, Changed, Destinations, Fate, Named, Review, SignIn, Usable, review},
    run,
    store::Facts,
    trouble, unreadable,
};
use crate::{
    compare,
    exit::Status,
    install::{Answer, arg, read, uncoded},
    kinds::Destination,
    obi::Problem,
    output::{self, Warning, Warnings},
    service, text,
};
use clap::ArgMatches;
use openbindings::ConformantDocument;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::SystemTime,
};

const UPDATE: &str = "runtime update";
const OBI: &str = "<obi>";

/// Whether ob asks before it puts another version in place. It is
/// provisional, and it is only here.
fn asks(_: &Review) -> bool {
    true
}

/// Another version of an application's document. It is read once, and saved
/// as it was read.
struct New {
    document: ConformantDocument,
    from: Origin,
    /// What ob says of the data of its kinds, if anything.
    kind_data: Option<String>,
    /// The command that reviews it.
    command: String,
}
/// What a new version changes of a registered application as it is now.
struct Update {
    saved: Facts,
    old: ConformantDocument,
    registration: Registration,
    review: Review,
    lines: Vec<Lines>,
}
impl Update {
    /// What a yes is for: this registration, with this document and these
    /// commands, the new document from where it was read, and what the review
    /// says, which also depends on what is stored and on the programs here.
    fn digest(&self) -> String {
        let (saved, new) = (&self.saved.registration, &self.registration);
        let said = |lines: &Lines| -> Vec<_> {
            let said = lines.all.iter();
            said.map(|line| (line.text.clone(), line.signs_in))
                .collect()
        };
        let said: Vec<_> = self.lines.iter().map(said).collect();
        let facts = (
            (&saved.id, &saved.digest, &saved.origin),
            &self.saved.exposures,
            (&new.digest, &new.origin),
            said,
        );
        fingerprint(&serde_json::to_vec(&facts).expect("facts are JSON"))
    }
    /// How many lines there are of what a person decides, where they are too
    /// many to see at once.
    fn many(&self, command: &str) -> Vec<String> {
        (self.lines.iter())
            .filter(|lines| lines.whole && lines.all.len() > output::SHOWN)
            .map(|lines| {
                format!(
                    "{} {}: {command} --no-input shows them all, and changes nothing",
                    text::grouped(lines.all.len()),
                    lines.of
                )
            })
            .collect()
    }
    fn shown(&self) -> Vec<String> {
        (self.lines.iter()).flat_map(Lines::shown).collect()
    }
}

/// A line of a review, whole. It is shown up to a length.
struct Line {
    text: String,
    /// Whether it is of an operation whose calls can use a stored sign-in,
    /// which the line then says at its end.
    signs_in: bool,
}
impl Line {
    fn of(named: &Named, text: String) -> Self {
        let signs_in = named.signed_in;
        Self { text, signs_in }
    }
    fn shown(&self) -> String {
        let mut shown = text::short_line(&self.text).into_owned();
        if self.signs_in {
            shown.push_str(". It can use a sign-in you gave");
        }
        shown
    }
}
impl From<String> for Line {
    fn from(text: String) -> Self {
        let signs_in = false;
        Self { text, signs_in }
    }
}
/// The lines of a review that say one kind of thing.
struct Lines {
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
    fn shown(&self) -> Vec<String> {
        let all: Vec<_> = self.all.iter().map(Line::shown).collect();
        if self.whole {
            return all;
        }
        let shown = output::capped(&all, |left| {
            let rest = &self.all[self.all.len() - left..];
            let signing = match rest.iter().filter(|line| line.signs_in).count() {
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

pub(in crate::install) fn update(
    args: &ArgMatches,
    json: bool,
    warnings: &Warnings,
) -> Result<Answer> {
    let name = arg(args, "name")?;
    let application = argument(name);
    let store = Store::read()?.filter(|_| names::shaped(name));
    let store = store.ok_or_else(|| absent(&application))?;
    let (saved, _) = (store.document(name)).map_err(|unread| unreadable(&store, name, unread))?;
    of_its_own(&store, &saved.registration)?;
    let given = args.get_one::<String>("obi");
    let place = match given {
        Some(given) => given.clone(),
        None => again(&saved.registration)?,
    };
    let give = give(name);
    let gone = read::Supplied {
        other_line: None,
        missing: &give,
    };
    let supplied = given.is_none().then_some(&gone);
    let (document, loaded) = read::document(&place, UPDATE, OBI, supplied, warnings)?;
    let from = origin(&place, &loaded)?;
    let same = &saved.registration;
    if same.is_of(&document.as_bytes()) && same.origin == from {
        return Ok(answer(&saved, json).summary(format!(
            "nothing differs: {application} is what {} has",
            shown(same)
        )));
    }
    let validate = read::validate(&place, OBI);
    let kind_data = crate::validate::kind_data_warning(&place, &document, &loaded, &validate)
        .map_err(|e| trouble(crate::obi::reason(&e)))?;
    let mut command = format!("ob {UPDATE} {name}");
    if let Some(given) = given {
        command.push_str(&format!(" {}", read::operand(given, OBI)));
    }
    let new = New {
        document,
        from,
        kind_data,
        command,
    };
    let update = reviewed(&store, name, &new)?;
    let digest = update.digest();
    let accepted = args.get_one::<String>("accept");
    let agreed = match accepted {
        Some(accepted) => *accepted == digest,
        None => !asks(&update.review),
    };
    if agreed {
        return save(name, &new, &digest, json);
    }
    let differs = match accepted {
        Some(_) => format!("--accept is for another update of {application} than this one"),
        None => format!("{application} would change"),
    };
    let many = update.many(&new.command);
    let mut details = [many.clone(), update.shown()].concat();
    if accepted.is_none() && !args.get_flag("no-input") && service::prompt::interactive() {
        // The first of many lines can be out of sight when ob asks.
        eprint(&differs, &[&details[..], &many].concat())?;
        // They are said once.
        details.clear();
        if service::ask(&format!("Update {application}? [y/N] "))? {
            return save(name, &new, &digest, json);
        }
    }
    let mut problem = Problem::new(
        Status::Refused,
        CODE,
        format!("{differs}, and nothing was changed"),
    );
    problem.details = details;
    Err(problem.hint(format!(
        "{} --accept {digest} makes this change",
        new.command
    )))
}

fn reviewed(store: &Store, name: &str, new: &New) -> Result<Update> {
    let (saved, bytes) =
        (store.document(name)).map_err(|unread| unreadable(store, name, unread))?;
    of_its_own(store, &saved.registration)?;
    let old = crate::document_limits::validate(&bytes)
        .ok()
        .and_then(|read| read.conformant())
        .ok_or_else(|| trouble(format!("cannot read the document of {}", argument(name))))?;
    Ok(compared(saved, old, new))
}

/// Saves an update as it was reviewed, with this digest. The review is made
/// again under the lock, since anything that it says can have changed. The
/// context store's lock is taken inside this one, as a removal takes the two.
fn save(name: &str, new: &New, digest: &str, json: bool) -> Result<Answer> {
    let application = argument(name);
    let store = Store::write()?;
    let update = reviewed(&store, name, new)?;
    if update.digest() != digest {
        return Err(Problem::new(
            Status::Refused,
            CODE,
            format!(
                "what the update of {application} would change is no longer what was shown, and nothing was changed"
            ),
        )
        .hint(format!("{} reviews it as it is now", new.command)));
    }
    let registration = &update.registration;
    let mut facts = Facts {
        registration: registration.clone(),
        exposures: update.saved.exposures.clone(),
    };
    let followed = &update.review.followed;
    for exposure in &mut facts.exposures {
        if let Some(operation) = &mut exposure.operation
            && let Some(followed) = followed.iter().find(|it| it.was == *operation)
        {
            operation.clone_from(&followed.is);
        }
    }
    let (mut moved, mut removed) = (vec![], vec![]);
    let mut warnings: Vec<_> = mistaken(registration, &facts.exposures)
        .into_iter()
        .collect();
    for sign_in in &update.review.sign_ins {
        let source = &sign_in.source;
        let (was, is) = (update.old.source(source), new.document.source(source));
        match (sign_in.fate, was, is) {
            (Fate::Kept, Some(was), Some(is)) => moved.push((was, is)),
            (Fate::OtherKind | Fate::NoSource, Some(was), _) => removed.push(was),
            _ => {}
        }
        if !sign_in.fate.kept() && sign_in.stored.is_some() {
            let again = (sign_in.fate != Fate::NoSource).then(|| {
                let source = text::shell(source);
                format!("ob context set {application} {source} - stores one")
            });
            let said = self::sign_in(sign_in).swap_remove(0);
            warnings.push(Warning::new(said).hints(again.into_iter().collect()));
        }
    }
    service::follow(&key_of(&registration.id), &moved, &removed, || {
        store.save(&facts, &new.document.as_bytes())
    })?;
    Ok(answer(&facts, json)
        .summary(format!(
            "updated {name} to what {} had",
            shown(registration)
        ))
        .done(format!("application {name} was updated"))
        .warnings(warnings))
}

fn answer(facts: &Facts, json: bool) -> Answer {
    match json {
        true => Answer::report("application", report(facts)),
        false => Answer::text(format!("{}\n", argument(&facts.registration.name))),
    }
}

fn give(name: &str) -> String {
    format!("ob {UPDATE} {name} <obi> reads the document you give")
}
/// Where a registration's document can be read again.
fn again(registration: &Registration) -> Result<String> {
    let name = &registration.name;
    let give = give(name);
    let unknown = |why: &str| {
        let application = argument(name);
        uncoded(format!(
            "cannot tell where to read {application} again: {why}"
        ))
    };
    match &registration.origin {
        Origin::File { location } => Ok(location.clone()),
        Origin::Url {
            location,
            shortened: false,
            ..
        } => Ok(location.clone()),
        Origin::Url { .. } => {
            Err(unknown("ob did not keep the whole address, which can hold a secret").hint(give))
        }
        Origin::Bundled { .. } => Err(unknown("it came with ob").hint(format!(
            "ob runtime restore {name} puts the one of this ob in place"
        ))),
        Origin::Piped | Origin::Supplied => Err(unknown("it was given as text").hint(give)),
    }
}

fn compared(saved: Facts, old: ConformantDocument, new: &New) -> Update {
    let was = &saved.registration;
    let (now, from) = (utc(SystemTime::now()), new.from.clone());
    let registration =
        Registration::new(was.id.clone(), was.name.clone(), &new.document, from, now);
    let before = run::version(was, &saved.exposures, &old);
    let after = run::version(&registration, &saved.exposures, &new.document);
    let key = key_of(&was.id);
    let review = review(&before, &after, |source| run::stored(&key, source));
    let mut lines = vec![Lines::each(
        "lines about the document itself",
        vouched(was, &registration),
    )];
    lines.extend(told(&review));
    let compared = callers(&review, &old, &new.document);
    lines.push(Lines::some("lines about inputs and outputs", compared));
    let same = (review.sign_ins.iter()).all(|sign_in| sign_in.fate == Fate::Same);
    let sign_ins = if same { review.sign_ins.len() } else { 0 };
    if lines.iter().map(|lines| lines.all.len()).sum::<usize>() == sign_ins {
        (lines[0].all).push("it says the same in other bytes".to_owned().into());
    }
    let kind_data = new.kind_data.clone();
    lines.push(Lines::some("lines about the data of its kinds", kind_data));
    Update {
        saved,
        old,
        registration,
        review,
        lines,
    }
}

/// Who vouches for the document now, and what follows from that.
fn vouched(was: &Registration, is: &Registration) -> Vec<String> {
    let mut lines = vec![];
    if was.origin != is.origin {
        lines.push(format!(
            "it comes from {}, and not {}",
            shown(is),
            shown(was)
        ));
    }
    let asks = |it: &Registration| asked_about(&argument(&it.name), Some(&it.origin)).is_some();
    match (asks(was), asks(is)) {
        (true, false) => {
            lines.push("ob no longer asks before it starts a program for it".into());
        }
        (false, true) => lines.push("ob asks before it starts a program for it".into()),
        _ => {}
    }
    if was.claims != is.claims {
        let [was, is] = [was, is].map(|it| title(it).unwrap_or_else(|| "(unnamed)".into()));
        lines.push(format!("it calls itself {is}, and not {was}"));
    }
    lines
}

/// An operation, with the commands that lead to it.
fn operation(named: &Named) -> String {
    let key = text::excerpt(&named.operation);
    if named.commands.is_empty() {
        return key;
    }
    format!("{key} ({})", commands(&named.commands))
}
fn commands(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| text::cut(name)).collect();
    some(&names, ", ")
}

/// The review in words, with what matters most first.
fn told(review: &Review) -> Vec<Lines> {
    let moved = review.moved.iter().map(|moved| {
        let was = text::excerpt(&moved.was);
        let is = text::excerpt(&moved.is.operation);
        let line = match &moved.is.commands[..] {
            [] => format!("a name of {was} now means {is}, another operation"),
            names => format!("{} now calls {is}, and not {was}", commands(names)),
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
    let added =
        (review.added.iter()).map(|added| Line::of(added, format!("adds {}", operation(added))));
    let gone = (review.gone.iter()).map(|gone| format!("no longer has {}", operation(gone)));
    let unavailable = review.unavailable.iter().map(|one| {
        let before = match one.before {
            true => ", which it could before",
            false => "",
        };
        let why = text::visible(&one.why);
        format!("ob cannot call {}{before}: {why}", operation(&one.is))
    });
    // The name and the version are said where the document's own claims are.
    let parts: Vec<_> = (review.parts.iter())
        .filter(|part| !matches!(&***part, "name" | "version"))
        .map(|part| text::excerpt(part))
        .collect();
    let parts = (!parts.is_empty()).then(|| format!("changes {}", some(&parts, " and ")));
    let destinations = review.destinations.iter().flat_map(destination);
    let sign_ins = review.sign_ins.iter().flat_map(sign_in);
    let (rebound, sources) = changed(&review.changed);
    vec![
        Lines::each("names that mean another operation now", moved),
        Lines::some("operations called in another way", rebound),
        Lines::some("changed sources", sources),
        Lines::each("new destinations", destinations),
        Lines::each("lines about sign-ins", sign_ins),
        Lines::some("commands that follow their operation", followed),
        Lines::some("commands that lead to nothing", without),
        Lines::some("new operations", added),
        Lines::some("operations that are gone", gone),
        Lines::some("operations that ob cannot call", unavailable),
        Lines::some("changed parts", parts),
    ]
}

/// Each operation with bindings of its own that differ, and then those that
/// only use a source that does, by that source.
fn changed(changed: &[Changed]) -> (Vec<Line>, Vec<String>) {
    let mut lines = vec![];
    let mut using: BTreeMap<(bool, &str), Vec<String>> = BTreeMap::new();
    for changed in changed {
        for binding in &changed.bindings {
            let line = format!(
                "calls {} in another way: {}",
                operation(&changed.is),
                rebound(binding)
            );
            lines.push(Line::of(&changed.is, line));
        }
        for source in &changed.sources {
            let using = using.entry((!changed.is.signed_in, source)).or_default();
            using.push(operation(&changed.is));
        }
    }
    let sources = using.into_iter().map(|((_, source), operations)| {
        format!(
            "changes the source {}, which {} {}",
            text::excerpt(source),
            some(&operations, " and "),
            if operations.len() == 1 { "uses" } else { "use" },
        )
    });
    (lines, sources.collect())
}
fn rebound(binding: &Binding) -> String {
    let key = text::excerpt(&binding.key);
    let (was, is) = match (&binding.was, &binding.is) {
        (Some(was), Some(is)) => (was, is),
        (None, _) => return format!("the binding {key} is new"),
        (_, None) => return format!("the binding {key} is gone"),
    };
    let value = |of: &openbindings::JsonValue, member: &str| match of.get(member) {
        Some(value) => match value.as_str() {
            Some(text) => text::excerpt(&text),
            None => text::cut(&value.text()),
        },
        None => "nothing".into(),
    };
    let members = super::review::differing(was.view(), is.view());
    let members: Vec<_> = (members.iter())
        .map(|member| {
            let (was, is) = (value(was, member), value(is, member));
            format!("{} {is}, and not {was}", text::excerpt(member))
        })
        .collect();
    let (first, more) = output::shown_items(&members);
    let mut said = first.join("; the ");
    if more > 0 {
        said.push_str(&format!("; and {} more", text::grouped(more)));
    }
    format!("the binding {key} has the {said}")
}

fn destination(found: &Destinations) -> Vec<String> {
    let source = text::excerpt(&found.source);
    let mut lines: Vec<_> = (found.new.iter())
        .map(|to| match to {
            Destination::Program { name, file } => {
                let file = match file {
                    Some(file) => {
                        format!("which is {} now", text::visible(&file.to_string_lossy()))
                    }
                    None => "which ob does not find now".into(),
                };
                format!(
                    "starts a program it did not: {}, {file}, for the source {source}",
                    text::excerpt(name)
                )
            }
            Destination::Address(address) => format!(
                "calls an address it did not: {}, for the source {source}",
                address.shown
            ),
            Destination::SignIn(address) => format!(
                "signs in at a place it did not: {}, for the source {source}",
                text::address_excerpt(address)
            ),
        })
        .collect();
    if found.untold {
        lines.push(format!("ob cannot tell where the source {source} leads"));
    }
    lines
}

fn sign_in(sign_in: &SignIn) -> Vec<String> {
    let source = text::excerpt(&sign_in.source);
    let which = match (sign_in.fate, &sign_in.stored) {
        (Fate::Again, Some(_)) => format!(
            "a sign-in is already stored for the source {source} as this version has it, and"
        ),
        (_, Some(_)) => format!("the sign-in for the source {source}"),
        (_, None) => format!("a sign-in for the source {source}, if one is stored,"),
    };
    let held = (sign_in.stored.as_ref()).and_then(|stored| stored.held.as_ref());
    let chosen = held.map_or(&[][..], |held| &held.chosen);
    let chosen = match chosen {
        [] => String::new(),
        chosen => format!(", with {}", text::series(chosen, "and")),
    };
    let mut lines = vec![match sign_in.fate {
        Fate::Same => format!("{which} stays as it is{chosen}"),
        Fate::Kept | Fate::Again => format!("{which} {}", kept(sign_in, &chosen)),
        Fate::InAddress => format!(
            "{which} is not used: it would be sent in an address, which services often keep"
        ),
        Fate::Untold => {
            format!("{which} is not used: ob cannot tell whether it would be sent in an address")
        }
        Fate::Unbound => format!(
            "{which} is not used: its kind does not say that a changed source cannot send it elsewhere"
        ),
        Fate::OtherKind => format!("{which} is deleted: the source has another kind"),
        Fate::NoSource => format!("{which} is deleted: the source is gone"),
    }];
    if matches!(sign_in.fate, Fate::Kept | Fate::Again) {
        lines.extend(sign_in.resent.iter().map(|resent| {
            let sends = format!(
                "sends {} of the source {source} {}",
                text::excerpt(&resent.credential),
                resent.is
            );
            match &resent.was {
                Some(was) => format!("{sends}, and not {was}"),
                None => format!("{sends}, and did not send it"),
            }
        }));
    }
    // An operation's own choice goes before the one for all of the source.
    if let Some(stored) = sign_in.stored.as_ref().filter(|_| sign_in.fate.kept()) {
        lines.extend(stored.chosen.iter().map(|(operation, chosen)| {
            let chosen = text::series(chosen, "and");
            format!("calls {} with {chosen}", text::excerpt(operation))
        }));
    }
    lines
}
/// What a sign-in that goes on is good for, with what was `chosen` for it.
fn kept(sign_in: &SignIn, chosen: &str) -> String {
    let each = |names: &BTreeSet<String>, show: fn(&str) -> String, last: &str| {
        let names: Vec<_> = names.iter().map(|name| show(name)).collect();
        some(&names, last)
    };
    let origins = |origins, last| each(origins, |origin| text::visible(origin).into_owned(), last);
    let names = |names, last| each(names, text::excerpt, last);
    match &sign_in.usable {
        Usable::Used { but } => {
            let renews = match &sign_in.stored {
                Some(stored) if stored.renews => ", also to renew itself",
                _ => "",
            };
            let asks = match but.is_empty() {
                true => String::new(),
                false => format!("; ob will ask for one for {}", origins(but, " and ")),
            };
            format!("stays in use{renews}{chosen}{asks}")
        }
        Usable::Elsewhere { held, asked } => format!(
            "is kept for {} only{chosen}; ob will ask for one for {}",
            origins(held, " and "),
            origins(asked, " or ")
        ),
        Usable::Named { held, asked } => format!(
            "is kept as {} only{chosen}; ob will ask for {}",
            names(held, " and "),
            names(asked, " or ")
        ),
        Usable::Unneeded => format!("is kept{chosen}, and no call uses it now"),
        Usable::Untold => format!("is kept{chosen}, for the places it was given for only"),
    }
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
        compare::Side::new(document.clone(), name.into(), name.into(), OBI)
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
    let compatible: Vec<_> = (review.described.iter())
        .filter(|it| !rows.iter().any(|(key, _)| *key == it.operation))
        .map(operation)
        .collect();
    let mut lines: Vec<_> = (rows.iter())
        .flat_map(|(key, lines)| {
            lines
                .iter()
                .map(move |line| format!("{}: {}", text::excerpt(key), text::visible(line)))
        })
        .collect();
    if !compatible.is_empty() {
        lines.push(format!(
            "describes {} in another way, and what worked still does",
            some(&compatible, " and ")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::applications::{exposure::Exposure, review::Stored};
    use crate::kinds::Held;
    use serde_json::{Value, json};

    fn document(value: &Value) -> ConformantDocument {
        let read = crate::document_limits::validate(value.to_string().as_bytes()).unwrap();
        read.conformant().unwrap_or_else(|| panic!("{value}"))
    }
    fn file(location: &str) -> Origin {
        Origin::File {
            location: location.into(),
        }
    }
    fn of(id: &str, old: &Value, new: &Value, from: Origin) -> Update {
        let (old, new) = (document(old), document(new));
        let registration =
            Registration::new(id.into(), "acme".into(), &old, file("/a"), String::new());
        let exposures = vec![Exposure {
            address: super::super::paths::Path::read("acme").unwrap(),
            operation: None,
        }];
        let saved = Facts {
            registration,
            exposures,
        };
        let new = New {
            document: new,
            from,
            kind_data: None,
            command: String::new(),
        };
        compared(saved, old, &new)
    }

    /// A yes is for exactly one change.
    #[test]
    fn the_digest_is_for_one_update() {
        let document =
            |version: &str| json!({"openbindings": "0.2.0", "version": version, "operations": {}});
        let (one, two, three) = (document("1"), document("2"), document("3"));
        let digest = of("1", &one, &two, file("/a")).digest();
        assert_eq!(digest, of("1", &one, &two, file("/a")).digest());
        for other in [
            of("2", &one, &two, file("/a")),
            of("1", &three, &two, file("/a")),
            of("1", &one, &three, file("/a")),
            of("1", &one, &two, file("/b")),
        ] {
            assert_ne!(digest, other.digest(), "{:?}", other.shown());
        }
        let mut exposed = of("1", &one, &two, file("/a"));
        exposed.saved.exposures.clear();
        assert_ne!(digest, exposed.digest());
        // What the review says can depend on more than these.
        let mut said = of("1", &one, &two, file("/a"));
        said.lines[0].all[0].text.push('.');
        assert_ne!(digest, said.digest());
    }

    /// Those that a person decides are all there, and their number is first.
    #[test]
    fn many_lines_of_one_kind_are_counted() {
        let lines = || (0..3_000).map(|at| format!("line {at}"));
        let signs_in = lines().map(|text| Line {
            text,
            signs_in: true,
        });
        let shown = Lines::some("new operations", signs_in).shown();
        assert_eq!(shown[9], "line 9. It can use a sign-in you gave");
        let more = "and 2,990 more new operations, 2,990 of which can use a sign-in you gave";
        assert_eq!((shown.len(), &*shown[10]), (11, more));
        let eleven = Lines::some("x", vec![String::new(); 11]);
        let eleven = eleven.shown();
        assert_eq!(eleven.len(), 11);
        let document = json!({"openbindings": "0.2.0", "operations": {}});
        let mut update = of("1", &document, &document, file("/b"));
        assert!(update.many("ob x").is_empty());
        update.lines = vec![Lines::each("new destinations", lines())];
        assert_eq!(update.shown().len(), 3_000);
        let many = "3,000 new destinations: ob x --no-input shows them all, and changes nothing";
        assert_eq!(update.many("ob x"), [many]);
    }

    /// How long a line is is measured as it is shown, and what a call can do
    /// is still there after a long one.
    #[test]
    fn a_long_line_is_cut() {
        let name = text::excerpt(&"\u{202e}".repeat(3_000));
        assert_eq!(name.len(), 2 + 120 + "... (3,000 characters)".len());
        let line = Line {
            text: "x".repeat(36_000),
            signs_in: true,
        };
        let end = "x... (35,500 more characters). It can use a sign-in you gave";
        assert!(line.shown().ends_with(end) && line.shown().len() < 600);
        // The host of an address is there to read, also with other characters.
        let host = format!("https://{}.test", "a".repeat(240));
        assert_eq!(text::address_excerpt(&host), format!("\"{host}\""));
    }

    /// What a person chose is a part of what is shown, for the source and for
    /// an operation.
    #[test]
    fn a_stored_choice_is_told() {
        let held = Held {
            chosen: vec!["the login \"admin\" that you chose".into()],
            ..Held::default()
        };
        let user = vec!["the login \"user\" that you chose".into()];
        let said = |fate, usable| {
            let stored = Some(Stored {
                held: Some(held.clone()),
                chosen: BTreeMap::from([("list".into(), user.clone())]),
                renews: false,
            });
            let (source, resent) = ("api".into(), vec![]);
            sign_in(&SignIn {
                source,
                fate,
                stored,
                usable,
                resent,
            })
        };
        let which = "the sign-in for the source \"api\"";
        let with = "with the login \"admin\" that you chose";
        let list = "calls \"list\" with the login \"user\" that you chose";
        let but = BTreeSet::from(["https://b".to_owned()]);
        assert_eq!(
            said(Fate::Kept, Usable::Used { but }),
            [
                &format!("{which} stays in use, {with}; ob will ask for one for https://b"),
                list
            ]
        );
        let same = said(Fate::Same, Usable::Untold);
        assert_eq!(same, [&format!("{which} stays as it is, {with}"), list]);
        let unused = said(Fate::InAddress, Usable::Untold);
        assert!(unused.len() == 1 && !unused[0].contains("admin"));
    }

    /// Each sentence is true of what the next call does.
    #[test]
    fn a_kept_sign_in_is_told_as_it_is() {
        let set = |names: &[&str]| names.iter().map(|it| (*it).to_owned()).collect();
        let said = |fate, renews, usable| {
            let stored = Some(Stored {
                renews,
                ..Stored::default()
            });
            let (source, resent) = ("api".into(), vec![]);
            sign_in(&SignIn {
                source,
                fate,
                stored,
                usable,
                resent,
            })
            .swap_remove(0)
        };
        let used = |but: &[&str]| Usable::Used { but: set(but) };
        let which = "the sign-in for the source \"api\"";
        for (renews, usable, end) in [
            (false, used(&[]), "stays in use"),
            (true, used(&[]), "stays in use, also to renew itself"),
            (
                false,
                used(&["https://b"]),
                "stays in use; ob will ask for one for https://b",
            ),
            (
                false,
                Usable::Elsewhere {
                    held: set(&["https://a"]),
                    asked: set(&["https://b"]),
                },
                "is kept for https://a only; ob will ask for one for https://b",
            ),
            (
                false,
                Usable::Named {
                    held: set(&["key"]),
                    asked: set(&["k", "token"]),
                },
                "is kept as \"key\" only; ob will ask for \"k\" or \"token\"",
            ),
            (true, Usable::Unneeded, "is kept, and no call uses it now"),
            (
                true,
                Usable::Untold,
                "is kept, for the places it was given for only",
            ),
        ] {
            assert_eq!(said(Fate::Kept, renews, usable), format!("{which} {end}"));
        }
        let there = "a sign-in is already stored for the source \"api\" as this version has it, and stays in use";
        assert_eq!(said(Fate::Again, false, used(&[])), there);
    }

    #[test]
    fn a_registration_says_where_it_can_be_read_again() {
        let (one, url) = (
            json!({"openbindings": "0.2.0", "operations": {}}),
            |shortened| Origin::Url {
                location: "https://a.test/x".into(),
                served_by: None,
                shortened,
            },
        );
        let again = |from| again(&of("1", &one, &one, from).registration);
        assert_eq!(again(file("/a b")).ok().as_deref(), Some("/a b"));
        assert_eq!(again(url(false)).ok().as_deref(), Some("https://a.test/x"));
        let bundled = Origin::Bundled {
            name: "x".into(),
            distribution: "ob".into(),
        };
        for (from, hint) in [
            (url(true), "<obi>"),
            (Origin::Piped, "<obi>"),
            (Origin::Supplied, "<obi>"),
            (bundled, "ob runtime restore acme"),
        ] {
            let refused = again(from).unwrap_err();
            assert!(refused.hints[0].contains(hint), "{:?}", refused.hints);
        }
    }
}
