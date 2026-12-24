//! `ob runtime update`: what another version of an application's document
//! would change, shown before anything is saved.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, asked_about,
    commands::{eprint, shown, title, utc},
    key_of, names, of_its_own, origin,
    registration::fingerprint,
    review::{Binding, Changed, Destinations, Fate, Named, Review, SignIn, review},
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
    output::Warnings,
    service, text,
};
use clap::ArgMatches;
use openbindings::ConformantDocument;
use std::{collections::BTreeMap, time::SystemTime};

const UPDATE: &str = "runtime update";
const OBI: &str = "<obi>";

/// Whether ob asks before it puts another version in place. It is
/// provisional, and it is only here.
fn asks(_: &Update) -> bool {
    true
}

/// Another version of a registered application, and what it changes.
struct Update {
    saved: Facts,
    registration: Registration,
    /// The review in words, one line each.
    lines: Vec<String>,
}
impl Update {
    /// What a yes is for: this registration, with this document and these
    /// commands, and the new document from where it was read.
    fn digest(&self) -> String {
        let (saved, new) = (&self.saved.registration, &self.registration);
        let facts = (
            (&saved.id, &saved.digest, &saved.origin),
            &self.saved.exposures,
            (&new.digest, &new.origin),
        );
        fingerprint(&serde_json::to_vec(&facts).expect("facts are JSON"))
    }
}

pub(in crate::install) fn update(args: &ArgMatches, warnings: &Warnings) -> Result<Answer> {
    let name = arg(args, "name")?;
    let application = argument(name);
    let store = Store::read()?.filter(|_| names::shaped(name));
    let store = store.ok_or_else(|| absent(&application))?;
    let (saved, bytes) =
        (store.document(name)).map_err(|unread| unreadable(&store, name, unread))?;
    of_its_own(&store, &saved.registration)?;
    let given = args.get_one::<String>("obi");
    let place = match given {
        Some(given) => given.clone(),
        None => again(&saved.registration)?,
    };
    let (document, loaded) = read::document(&place, UPDATE, OBI, None, warnings)?;
    let from = origin(&place, &loaded)?;
    let same = &saved.registration;
    if same.is_of(&document.as_bytes()) && same.origin == from {
        return Ok(Answer::text(String::new()).summary(format!(
            "nothing differs: {application} is what {} has",
            shown(same)
        )));
    }
    let old = crate::document_limits::validate(&bytes)
        .ok()
        .and_then(|read| read.conformant())
        .ok_or_else(|| trouble(format!("cannot read the document of {application}")))?;
    let update = compared(saved, &old, &document, from);
    let digest = update.digest();
    let accepted = args.get_one::<String>("accept");
    let agreed = match accepted {
        Some(accepted) => *accepted == digest,
        None => !asks(&update),
    };
    if agreed {
        return save(&update);
    }
    let differs = match accepted {
        Some(_) => format!("--accept is for another update of {application} than this one"),
        None => format!("{application} would change"),
    };
    let mut details = update.lines.clone();
    if accepted.is_none() && !args.get_flag("no-input") && service::prompt::interactive() {
        eprint(&differs, &details)?;
        // They are said once.
        details.clear();
        if service::ask(&format!("Update {application}? [y/N] "))? {
            return save(&update);
        }
    }
    let mut problem = Problem::new(
        Status::Refused,
        CODE,
        format!("{differs}, and nothing was changed"),
    );
    problem.details = details;
    let place = given.map_or_else(String::new, |given| {
        format!(" {}", read::operand(given, OBI))
    });
    Err(problem.hint(format!(
        "ob {UPDATE} {name}{place} --accept {digest} makes this change"
    )))
}

fn save(_: &Update) -> Result<Answer> {
    Err(trouble(
        "ob cannot save an update yet, and nothing was changed".into(),
    ))
}

/// Where a registration's document can be read again.
fn again(registration: &Registration) -> Result<String> {
    let name = &registration.name;
    let give = format!("ob {UPDATE} {name} <obi> reads the document you give");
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

fn compared(
    saved: Facts,
    old: &ConformantDocument,
    new: &ConformantDocument,
    from: Origin,
) -> Update {
    let was = &saved.registration;
    let now = utc(SystemTime::now());
    let registration = Registration::new(was.id.clone(), was.name.clone(), new, from, now);
    let before = run::version(was, &saved.exposures, old);
    let after = run::version(&registration, &saved.exposures, new);
    let key = key_of(&was.id);
    let review = review(&before, &after, |source| {
        service::store::holds(&key, source)
    });
    let mut lines = vouched(was, &registration);
    lines.extend(told(&review));
    lines.extend(callers(&review, old, new));
    if lines.is_empty() {
        lines.push("it says the same in other bytes".into());
    }
    Update {
        saved,
        registration,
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

fn quoted(text: &str) -> String {
    text::visible(&crate::json::quoted(text)).into_owned()
}
/// An operation, with the commands that lead to it.
fn operation(named: &Named) -> String {
    let key = quoted(&named.operation);
    if named.commands.is_empty() {
        return key;
    }
    format!("{key} ({})", text::visible(&named.commands.join(", ")))
}
fn signing(named: &Named) -> &'static str {
    match named.signed_in {
        true => ". It can use a sign-in you gave",
        false => "",
    }
}

/// The review in words, with what matters most first.
fn told(review: &Review) -> Vec<String> {
    let mut lines = vec![];
    for moved in &review.moved {
        let was = quoted(&moved.was);
        let is = quoted(&moved.is.operation);
        let signing = signing(&moved.is);
        lines.push(match &moved.is.commands[..] {
            [] => format!("a name of {was} now means {is}, another operation{signing}"),
            names => format!(
                "{} now calls {is}, and not {was}{signing}",
                text::visible(&names.join(", "))
            ),
        });
    }
    lines.extend(changed(&review.changed));
    lines.extend(review.destinations.iter().flat_map(destination));
    lines.extend(review.sign_ins.iter().flat_map(sign_in));
    for followed in &review.followed {
        lines.push(format!(
            "{} follows {}, which is {} now",
            text::visible(&followed.command),
            quoted(&followed.was),
            quoted(&followed.is)
        ));
    }
    for command in &review.without {
        lines.push(format!(
            "{} stays and leads to nothing, since {} is gone",
            text::visible(&command.name),
            quoted(&command.operation)
        ));
    }
    for added in &review.added {
        lines.push(format!("adds {}{}", operation(added), signing(added)));
    }
    for gone in &review.gone {
        lines.push(format!("no longer has {}", operation(gone)));
    }
    for one in &review.unavailable {
        let before = match one.before {
            true => ", which it could before",
            false => "",
        };
        lines.push(format!(
            "ob cannot call {}{before}: {}",
            operation(&one.is),
            text::visible(&one.why)
        ));
    }
    // The name and the version are said where the document's own claims are.
    let parts: Vec<_> = (review.parts.iter())
        .filter(|part| !matches!(&***part, "name" | "version"))
        .map(|part| quoted(part))
        .collect();
    if !parts.is_empty() {
        lines.push(format!("changes {}", text::series(&parts, "and")));
    }
    lines
}

/// Each operation with bindings of its own that differ, and then those that
/// only use a source that does, by that source.
fn changed(changed: &[Changed]) -> Vec<String> {
    let mut lines = vec![];
    let mut using: BTreeMap<(bool, &str), Vec<String>> = BTreeMap::new();
    for changed in changed {
        for binding in &changed.bindings {
            lines.push(format!(
                "calls {} in another way: {}{}",
                operation(&changed.is),
                rebound(binding),
                signing(&changed.is)
            ));
        }
        for source in &changed.sources {
            let using = using.entry((!changed.is.signed_in, source)).or_default();
            using.push(operation(&changed.is));
        }
    }
    for ((_, source), operations) in using {
        lines.push(format!(
            "changes the source {}, which {} {}",
            quoted(source),
            text::series(&operations, "and"),
            if operations.len() == 1 { "uses" } else { "use" },
        ));
    }
    lines
}
fn rebound(binding: &Binding) -> String {
    let key = quoted(&binding.key);
    let (was, is) = match (&binding.was, &binding.is) {
        (Some(was), Some(is)) => (was, is),
        (None, _) => return format!("the binding {key} is new"),
        (_, None) => return format!("the binding {key} is gone"),
    };
    let value = |of: &openbindings::JsonValue, member: &str| match of.get(member) {
        Some(value) => text::visible(&value.text()).into_owned(),
        None => "nothing".into(),
    };
    let members = super::review::differing(was.view(), is.view());
    let members: Vec<_> = (members.iter())
        .map(|member| {
            let (was, is) = (value(was, member), value(is, member));
            format!("{} {is}, and not {was}", text::visible(member))
        })
        .collect();
    format!("the binding {key} has the {}", members.join("; the "))
}

fn destination(found: &Destinations) -> Vec<String> {
    let source = quoted(&found.source);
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
                    quoted(name)
                )
            }
            Destination::Address(address) => format!(
                "calls an address it did not: {}, for the source {source}",
                text::visible(address)
            ),
        })
        .collect();
    if found.untold {
        lines.push(format!("ob cannot tell where the source {source} leads"));
    }
    lines
}

fn sign_in(sign_in: &SignIn) -> Vec<String> {
    let source = quoted(&sign_in.source);
    let which = match sign_in.stored {
        Some(_) => format!("the sign-in for the source {source}"),
        None => format!("a sign-in for the source {source}, if one is stored,"),
    };
    let mut lines = vec![match sign_in.fate {
        Fate::Same => format!("{which} stays as it is"),
        Fate::Kept => format!("{which} stays in use, also to renew itself"),
        Fate::InAddress => format!(
            "{which} is not used: it would be sent in an address, which services often keep, or ob cannot tell"
        ),
        Fate::Unbound => format!(
            "{which} is not used: its kind does not say that a changed source cannot send it elsewhere"
        ),
        Fate::OtherKind => format!("{which} is deleted: the source has another kind"),
        Fate::NoSource => format!("{which} is deleted: the source is gone"),
    }];
    if sign_in.fate.kept() {
        lines.extend(sign_in.resent.iter().map(|resent| {
            format!(
                "sends {} of the source {source} {}, and not {}",
                quoted(&resent.credential),
                text::visible(&resent.is),
                text::visible(&resent.was)
            )
        }));
    }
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
                .map(move |line| format!("{}: {line}", quoted(key)))
        })
        .collect();
    if !compatible.is_empty() {
        lines.push(format!(
            "describes {} in another way, and what worked still does",
            text::series(&compatible, "and")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::applications::exposure::Exposure;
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
        compared(saved, &old, &new, from)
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
            assert_ne!(digest, other.digest(), "{:?}", other.lines);
        }
        let mut exposed = of("1", &one, &two, file("/a"));
        exposed.saved.exposures.clear();
        assert_ne!(digest, exposed.digest());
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
