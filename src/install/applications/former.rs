//! The paths that applications gave up. Whoever saved a call, in a script or
//! as an OBI from `ob runtime describe`, may still make it, and would not
//! notice that it now reaches something else. So ob asks a person before it
//! puts anything else where such a call arrives.
//!
//! This is for calls that were forgotten. It is no security boundary, and
//! what shows that an application is the same one need not prove it.
use super::{
    Origin, Registration, argument, commands::leads, exposure::Exposure, paths::Path, run,
    store::Facts,
};
use crate::text;
use openbindings::ConformantDocument;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The key of each operation below a path, and each word that names it there.
/// The key stands once, however many aliases it has.
pub(super) type Names = BTreeMap<String, Vec<String>>;
/// The words of each call that a path receives, and the operation's key.
type Calls<'a> = BTreeMap<Vec<&'a str>, &'a str>;
/// How much text the names of one application may take on record, in bytes, at
/// all the paths that it gives up together. It leaves room for the paths of
/// others.
const MOST_NAMES: usize = 1 << 20;

/// One path that an application gave up.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Former {
    #[serde(flatten)]
    exposure: Exposure<Path>,
    /// What the names below the path led to, but for those that lead somewhere
    /// again. None for a single operation, and where the document could not be
    /// read or has too many names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    names: Option<Names>,
    /// The registration it led to, which may be gone.
    name: String,
    id: String,
    origin: Origin,
    digest: String,
    /// When it was given up, in UTC (RFC 3339).
    until: String,
}

/// An application that is to have a new path.
pub(super) struct New<'a> {
    pub registration: &'a Registration,
    pub document: &'a ConformantDocument,
}

/// What an old path means for a new one.
struct Met {
    question: Option<Question>,
    /// The record without the calls that arrive somewhere again.
    left: Option<Former>,
}
/// What a person has to know, in the parts of one sentence.
struct Question {
    led: String,
    until: String,
    arrives: String,
}

fn below<'a>(path: &'a [String], name: Option<&'a String>) -> Vec<&'a str> {
    path.iter().chain(name).map(String::as_str).collect()
}
fn calls<'a>(at: &'a Exposure<Path>, names: Option<&'a Names>) -> Calls<'a> {
    let path = at.address.words();
    if let Some(key) = &at.operation {
        return Calls::from([(below(path, None), &**key)]);
    }
    let named = names.into_iter().flatten();
    named
        .flat_map(|(key, names)| names.iter().map(move |name| (key, name)))
        .map(|(key, name)| (below(path, Some(name)), &**key))
        .collect()
}
/// Whether one call could arrive at both, whatever names there are. A path
/// takes only options after its own words and, where it leads to a whole
/// application, the name of an operation. So a call that has more words is
/// refused, and so is one that has fewer.
fn meet(one: &Exposure<Path>, other: &Exposure<Path>) -> bool {
    let (a, b) = (one.address.words(), other.address.words());
    let above = |long: &[String], short| long.split_last().is_some_and(|(_, above)| above == short);
    match (&one.operation, &other.operation) {
        (None, Some(_)) => above(b, a),
        (Some(_), None) => above(a, b),
        _ => a == b,
    }
}

/// The records of the paths that an application gives up together, and whether
/// the names below them are too many to keep. Then ob knows only the paths, and
/// asks before one leads to any other document.
pub(super) fn given_up(
    facts: &Facts,
    paths: &[Exposure<Path>],
    document: Option<&ConformantDocument>,
    until: &str,
) -> (Vec<Former>, bool) {
    let groups = paths.iter().filter(|path| path.operation.is_none()).count();
    let names = document.filter(|_| groups > 0).map(run::named);
    let size = |names: &Names| -> usize {
        let words = names
            .iter()
            .flat_map(|(key, names)| names.iter().chain([key]));
        words.map(String::len).sum()
    };
    let many = (names.as_ref()).is_some_and(|names| size(names) > MOST_NAMES / groups);
    let names = names.filter(|_| !many);
    let new = |path| Former::of(facts, path, names.as_ref(), until);
    (paths.iter().map(new).collect(), many)
}

impl Former {
    fn of(facts: &Facts, exposure: &Exposure<Path>, names: Option<&Names>, until: &str) -> Self {
        let its = &facts.registration;
        Self {
            exposure: exposure.clone(),
            names: names.filter(|_| exposure.operation.is_none()).cloned(),
            name: its.name.clone(),
            id: its.id.clone(),
            origin: its.origin.clone(),
            digest: its.digest.clone(),
            until: until.to_owned(),
        }
    }
    /// The same place it came from, or the same document, whatever its name is:
    /// removing one and registering it again is everyday work.
    fn is(&self, origin: &Origin, digest: &str) -> bool {
        self.digest == digest
            || match (&self.origin, origin) {
                (Origin::File { location: was }, Origin::File { location: is }) => was == is,
                // Without its query an address may stand for several documents.
                (
                    Origin::Url {
                        location: was,
                        shortened: false,
                        ..
                    },
                    Origin::Url {
                        location: is,
                        shortened: false,
                        ..
                    },
                ) => was == is,
                (Origin::Bundled { name: was, .. }, Origin::Bundled { name: is, .. }) => was == is,
                _ => false,
            }
    }
    /// Whether the record has only the path and not the names that were below it.
    fn nameless(&self) -> bool {
        self.exposure.operation.is_none() && self.names.is_none()
    }
    fn calls(&self) -> Calls<'_> {
        calls(&self.exposure, self.names.as_ref())
    }
    /// The record once these calls are of no more concern, if it says anything
    /// then.
    fn without(mut self, settled: &Calls<'_>) -> Option<Self> {
        let path = self.exposure.address.words();
        if self.exposure.operation.is_some() {
            return (!settled.contains_key(&below(path, None))).then_some(self);
        }
        let Some(keys) = &mut self.names else {
            return Some(self);
        };
        keys.retain(|_, names| {
            names.retain(|name| !settled.contains_key(&below(path, Some(name))));
            !names.is_empty()
        });
        (!keys.is_empty()).then_some(self)
    }
    /// What to ask before `new` has this path as well, and what is left to say
    /// afterwards. `names` are those of the new document, and `now` is what the
    /// path receives then.
    fn met(self, new: &New<'_>, names: &Names, to: &Exposure<Path>, now: &Calls<'_>) -> Met {
        if !meet(&self.exposure, to) {
            return Met {
                question: None,
                left: Some(self),
            };
        }
        let its = new.registration;
        let same = self.id == its.id || self.is(&its.origin, &its.digest);
        let nameless = self.nameless();
        let its_own = nameless && self.digest == its.digest;
        let had = if its_own {
            Some(names)
        } else {
            self.names.as_ref()
        };
        // An alias says that it is the same operation, as its key does. A key
        // is looked up once, however many names it had.
        let mut keys = BTreeMap::new();
        let mut is = |was| {
            let found = || Some(new.document.operation_identified_by(was)?.key().to_owned());
            keys.entry(was).or_insert_with(found).clone()
        };
        let other: Vec<_> = (calls(&self.exposure, had).into_iter())
            .filter_map(|(words, was)| Some((*now.get(&words)?, words, was)))
            .filter(|(key, _, was)| !same || is(was).as_deref() != Some(*key))
            .collect();
        let whole = to.operation.is_none();
        // An update can give another application any name later.
        let any = (nameless && !its_own) || (whole && !same);
        let question = match &other[..] {
            [(key, words, was), more @ ..] if same && !any => {
                let words: Vec<_> = words.iter().map(|word| text::shell(word)).collect();
                let more = match more.len() {
                    0 => String::new(),
                    more => format!(" (one of {} such calls)", text::grouped(more + 1)),
                };
                Some(Question {
                    led: self.led(&words.join(" "), Some(was)),
                    until: self.until.clone(),
                    arrives: self.arrives(its, Some(key)) + &more,
                })
            }
            other => (any || !other.is_empty()).then(|| Question {
                led: self.led(
                    &self.exposure.address.to_string(),
                    self.exposure.operation.as_deref(),
                ),
                until: self.until.clone(),
                arrives: self.arrives(its, to.operation.as_deref()),
            }),
        };
        let left = match whole && (any || nameless) {
            true => None,
            false => self.without(now),
        };
        Met { question, left }
    }
    fn led(&self, words: &str, operation: Option<&str>) -> String {
        let to = leads(operation, &self.name);
        format!("ob {} led to {to}", text::visible(words))
    }
    /// Where a saved call would arrive.
    fn arrives(&self, new: &Registration, operation: Option<&str>) -> String {
        let application = argument(&new.name);
        let application = match self.name == new.name && self.id != new.id {
            true => format!("the new {application}"),
            false => application,
        };
        match operation {
            Some(key) => {
                let key = crate::json::quoted(key);
                format!("{} of {application}", text::visible(&key))
            }
            None => application,
        }
    }
}

/// What to say before `new` gets these paths, and the records that are left
/// once it has them. None of the first where no saved call is concerned.
pub(super) fn concerned(
    all: &[Former],
    new: &New<'_>,
    paths: &[Exposure<Path>],
) -> (Option<String>, Vec<Former>) {
    let mut left = all.to_vec();
    if !(paths.iter()).any(|to| all.iter().any(|former| meet(&former.exposure, to))) {
        return (None, left);
    }
    let names = run::named(new.document);
    let mut led: Vec<(String, String)> = Vec::new();
    let mut arrives = None;
    for to in paths {
        let now = calls(to, Some(&names));
        let mut after = Vec::new();
        for met in (left.into_iter()).map(|former| former.met(new, &names, to, &now)) {
            after.extend(met.left);
            let Some(question) = met.question else {
                continue;
            };
            // One application can have given up one path more than once.
            match led.iter_mut().find(|(said, _)| *said == question.led) {
                Some((_, until)) => *until = question.until,
                None => led.push((question.led, question.until)),
            }
            arrives = Some(question.arrives);
        }
        left = after;
    }
    let said = |(led, until): &(String, String)| {
        let day = until.split('T').next().unwrap_or_default();
        format!("{led} until {day} (UTC)")
    };
    let led: Vec<_> = led.iter().map(said).collect();
    let why = arrives.map(|arrives| {
        let led = led.join("; ");
        format!("{led}, and a saved call could now reach {arrives}")
    });
    (why, left)
}

/// The records with these added. What an earlier one says of the same calls
/// gives way.
pub(super) fn with(all: Vec<Former>, more: Vec<Former>) -> Vec<Former> {
    let settled: Calls<'_> = more.iter().flat_map(Former::calls).collect();
    let again = |old: &Former| more.iter().any(|new| new.exposure == old.exposure);
    let left = (all.into_iter()).filter(|old| !(old.nameless() && again(old)));
    let mut all: Vec<_> = left.filter_map(|old| old.without(&settled)).collect();
    all.extend(more);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(keys: &[&str]) -> ConformantDocument {
        let operations: Vec<_> = keys.iter().map(|key| format!("\"{key}\":{{}}")).collect();
        let text = format!(
            r#"{{"openbindings":"0.2.0","operations":{{{}}}}}"#,
            operations.join(",")
        );
        let read = openbindings::validate_document(text).unwrap();
        read.conformant().unwrap()
    }
    fn at(path: &str, operation: Option<&str>) -> Exposure<Path> {
        Exposure {
            address: Path::read(path).unwrap(),
            operation: operation.map(str::to_owned),
        }
    }
    fn registration(id: &str, from: &str, document: &ConformantDocument) -> Registration {
        let origin = Origin::File {
            location: from.into(),
        };
        Registration::new(id.into(), "it".into(), document, origin, String::new())
    }
    /// Whether giving up one path and putting another application, or the same
    /// one again, at a second needs a yes.
    fn asks(was: (&str, Option<&str>), is: (&str, Option<&str>), same: bool) -> bool {
        let old = document(&["cancelOrder", "list"]);
        let new = document(match same {
            true => &["cancelOrder", "list", "more"],
            false => &["cancel-order", "list", "other"],
        });
        let facts = Facts {
            registration: registration("1", "/old", &old),
            exposures: vec![],
        };
        let day = "2026-12-24T01:02:03Z";
        let (all, _) = given_up(&facts, &[at(was.0, was.1)], Some(&old), day);
        let new = New {
            registration: &registration("2", if same { "/old" } else { "/new" }, &new),
            document: &new,
        };
        concerned(&all, &new, &[at(is.0, is.1)]).0.is_some()
    }

    /// Each pair here is one that a saved call can really get through, as
    /// tests/applications.rs shows with the program.
    #[test]
    fn another_application_is_asked_about_where_a_call_could_reach_it() {
        for (was, is) in [
            (("shop", None), ("shop", None)),
            (("shop", Some("list")), ("shop", Some("list"))),
            // Below: the word was the name of an operation.
            (("shop", None), ("shop cancel-order", Some("other"))),
            // Above: the word can become one.
            (("shop now", Some("list")), ("shop", None)),
        ] {
            assert!(asks(was, is, false), "{was:?} {is:?}");
        }
    }
    #[test]
    fn a_path_that_no_saved_call_can_reach_is_free() {
        for (was, is) in [
            (("shop", None), ("store", None)),
            (("shop", None), ("shop", Some("list"))),
            (("shop", Some("list")), ("shop", None)),
            (("shop", None), ("shop unknown", Some("list"))),
            (("shop", None), ("shop list", None)),
            (("shop", None), ("shop list now", Some("list"))),
            (("shop list", None), ("shop", None)),
            (("shop list now", Some("list")), ("shop", None)),
            (("shop now", Some("list")), ("shop", Some("list"))),
            (("shop", Some("list")), ("shop list", Some("list"))),
        ] {
            assert!(!asks(was, is, false), "{was:?} {is:?}");
        }
    }
    #[test]
    fn the_same_application_is_asked_about_only_for_another_operation() {
        for (was, is, asked) in [
            (("shop", None), ("shop", None), false),
            (("shop", Some("list")), ("shop", Some("list")), false),
            (("shop", Some("list")), ("shop", Some("more")), true),
            (
                ("shop", None),
                ("shop cancel-order", Some("cancelOrder")),
                false,
            ),
            (("shop", None), ("shop cancel-order", Some("list")), true),
            (("shop list", Some("list")), ("shop", None), false),
            (("shop more", Some("list")), ("shop", None), true),
            (("shop nothing", Some("list")), ("shop", None), false),
        ] {
            assert_eq!(asks(was, is, true), asked, "{was:?} {is:?}");
        }
    }
    /// The place it came from or its document is enough, and its name is not.
    #[test]
    fn an_application_that_comes_back_is_known_again() {
        let (one, two) = (document(&["a"]), document(&["b"]));
        let url = |location: &str, shortened| Origin::Url {
            location: location.into(),
            served_by: None,
            shortened,
        };
        let file = |location: &str| Origin::File {
            location: location.into(),
        };
        for (was, is, document, same) in [
            (file("/a"), file("/a"), &two, true),
            (file("/a"), file("/b"), &one, true),
            (file("/a"), file("/b"), &two, false),
            (
                url("https://a.test", false),
                url("https://a.test", false),
                &two,
                true,
            ),
            (
                url("https://a.test", true),
                url("https://a.test", true),
                &two,
                false,
            ),
            (Origin::Piped, Origin::Piped, &two, false),
            (Origin::Piped, Origin::Piped, &one, true),
        ] {
            let mut old = registration("1", "", &one);
            old.origin = was.clone();
            let facts = Facts {
                registration: old,
                exposures: vec![],
            };
            let (all, _) = given_up(&facts, &[at("shop", None)], Some(&one), "");
            let mut new = registration("2", "", document);
            new.origin = is;
            let new = New {
                registration: &new,
                document,
            };
            let to = at("shop", None);
            let asked = concerned(&all, &new, &[to]).0.is_some();
            assert_eq!(!asked, same, "{was:?}");
        }
    }
    /// One application that has these operations now, each a key and an alias.
    fn now(operations: &[(&str, &str)]) -> ConformantDocument {
        let operations: Vec<_> = (operations.iter())
            .map(|(key, alias)| format!("\"{key}\":{{\"aliases\":[\"{alias}\"]}}"))
            .collect();
        let text = format!(
            r#"{{"openbindings":"0.2.0","operations":{{{}}}}}"#,
            operations.join(",")
        );
        let read = openbindings::validate_document(text).unwrap();
        read.conformant().unwrap()
    }
    /// What `ob` says as one version after another has the path, and the names
    /// that are left on record.
    fn next(
        all: Vec<Former>,
        document: &ConformantDocument,
        to: (&str, Option<&str>),
    ) -> (Option<String>, Vec<String>) {
        let new = New {
            registration: &registration("2", "/it", document),
            document,
        };
        let (why, left) = concerned(&all, &new, &[at(to.0, to.1)]);
        let left = left.iter().flat_map(Former::calls);
        (why, left.map(|(words, _)| words.join(" ")).collect())
    }
    fn gave_up(document: &ConformantDocument, path: (&str, Option<&str>)) -> Former {
        let facts = Facts {
            registration: registration("1", "/it", document),
            exposures: vec![],
        };
        let paths = [at(path.0, path.1)];
        let (mut all, many) = given_up(&facts, &paths, Some(document), "2026-12-24T");
        assert!(!many);
        all.remove(0)
    }

    #[test]
    fn a_name_keeps_what_it_led_to_until_it_leads_somewhere_again() {
        let whole = ("shop", None);
        let old = now(&[("one", "first"), ("two", "second")]);
        let had = || vec![gave_up(&old, whole)];
        let same = ["shop first", "shop one", "shop second", "shop two"];
        let settled: [&str; 0] = [];
        assert_eq!(
            next(had(), &old, whole),
            (None, settled.map(String::from).to_vec())
        );
        // Nothing has the names, so all of them stay.
        let (why, left) = next(had(), &now(&[("other", "o")]), whole);
        assert_eq!((why, left), (None, same.map(String::from).to_vec()));
        // The new operation has the old key as an alias.
        let (why, left) = next(had(), &now(&[("first", "one")]), whole);
        assert_eq!(why, None);
        assert_eq!(left, ["shop second", "shop two"]);
        // And here it only has the old alias.
        let (why, left) = next(had(), &now(&[("first", "x")]), whole);
        let why = why.unwrap();
        assert!(
            why.starts_with(
                "ob shop first led to \"one\" of app:it until 2026-12-24 (UTC), and a "
            )
        );
        assert!(
            why.ends_with(" could now reach \"first\" of the new app:it"),
            "{why}"
        );
        assert_eq!(left, ["shop one", "shop second", "shop two"]);
        // Two names of one operation.
        let (why, _) = next(had(), &now(&[("first", "second")]), whole);
        assert!(why.unwrap().ends_with(" (one of 2 such calls)"));
        // A single one below the path settles its own word.
        let (why, left) = next(had(), &old, ("shop one", Some("two")));
        assert!(why.is_some());
        assert_eq!(left, ["shop first", "shop second", "shop two"]);
        let one = vec![gave_up(&old, ("shop one", Some("one")))];
        assert_eq!(next(one, &old, whole), (None, vec![]));
        let one = vec![gave_up(&old, ("shop", Some("one")))];
        let to = ("shop", Some("first"));
        assert_eq!(next(one, &now(&[("first", "one")]), to), (None, vec![]));
    }
    /// A later record says what each of its calls led to last.
    #[test]
    fn a_later_record_replaces_what_it_says_of_the_same_calls() {
        let old = gave_up(&now(&[("one", "first"), ("two", "second")]), ("shop", None));
        let one = gave_up(&now(&[("one", "first")]), ("shop first", Some("one")));
        let new = gave_up(&now(&[("three", "first")]), ("shop", None));
        let all = with(vec![old, one], vec![new]);
        let calls: Vec<_> = (all.iter().flat_map(Former::calls))
            .map(|(words, key)| format!("{}={key}", words.join(" ")))
            .collect();
        assert_eq!(
            calls,
            [
                "shop one=one",
                "shop second=two",
                "shop two=two",
                "shop first=three",
                "shop three=three"
            ]
        );
    }
    /// Without its names a path may have led to anything, but for the document
    /// that is still the same.
    #[test]
    fn a_path_whose_names_are_not_known_is_asked_about() {
        let old = now(&[("one", "first")]);
        let mut former = gave_up(&old, ("shop", None));
        former.names = None;
        assert_eq!(next(vec![former.clone()], &old, ("shop", None)).0, None);
        let (why, left) = next(vec![former], &now(&[("two", "x")]), ("shop", None));
        assert!(
            why.unwrap()
                .starts_with("ob shop led to every operation of app:it until ")
        );
        assert!(left.is_empty());
    }
    /// A key stands once on record, not once for each alias. Where the names
    /// are still too many, the path stays without them, and ob asks.
    #[test]
    fn a_long_key_with_many_aliases_takes_no_more_than_its_document() {
        let long = |letters: usize, aliases: usize| {
            let key = "k".repeat(letters);
            let aliases: Vec<_> = (0..aliases).map(|at| format!("\"a{at}\"")).collect();
            let aliases = aliases.join(",");
            let text = format!(
                r#"{{"openbindings":"0.2.0","operations":{{"{key}":{{"aliases":[{aliases}]}}}}}}"#
            );
            let read = openbindings::validate_document(text).unwrap();
            read.conformant().unwrap()
        };
        let paths = [
            at("shop", None),
            at("shop now", None),
            at("one", Some("a1")),
        ];
        let given = |document: &ConformantDocument, paths: &[Exposure<Path>]| {
            let facts = Facts {
                registration: registration("1", "/it", document),
                exposures: vec![],
            };
            given_up(&facts, paths, Some(document), "2026-12-24T")
        };
        let known =
            |all: &[Former]| -> Vec<_> { all.iter().map(|it| it.names.is_some()).collect() };
        let document = long(100_000, 700);
        let (all, many) = given(&document, &paths);
        assert_eq!((known(&all), many), (vec![true, true, false], false));
        let written = serde_json::to_vec(&all).unwrap().len();
        assert!(written < 500_000, "{written}");
        assert_eq!(all[0].calls().len(), 701);
        // The bound counts what all the paths of the application take.
        let more = (0..9).map(|count| at(&format!("p{count}"), None));
        let (all, many) = given(&document, &more.collect::<Vec<_>>());
        assert_eq!((known(&all), many), (vec![false; 9], true));
        // It is still asked about, but not for the document that it had.
        let other = now(&[("two", "x")]);
        assert!(next(all.clone(), &other, ("p1", None)).0.is_some());
        assert_eq!(next(all, &document, ("p1", None)).0, None);
    }
}
