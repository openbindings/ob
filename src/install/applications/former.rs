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

/// Each word that names an operation below a path, and the operation's key.
pub(super) type Names = BTreeMap<String, String>;
/// The words of each call that a path receives, and the operation's key.
type Calls = BTreeMap<Vec<String>, String>;

/// One path that an application gave up.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Former {
    #[serde(flatten)]
    exposure: Exposure<Path>,
    /// What the names below the path led to, but for those that lead somewhere
    /// again. None for a single operation, and where the document could not be
    /// read.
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

fn below(path: &[String], name: &String) -> Vec<String> {
    [path, std::slice::from_ref(name)].concat()
}
fn calls(at: &Exposure<Path>, names: &Names) -> Calls {
    let path = at.address.words();
    match &at.operation {
        Some(key) => Calls::from([(path.to_vec(), key.clone())]),
        None => (names.iter())
            .map(|(name, key)| (below(path, name), key.clone()))
            .collect(),
    }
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

impl Former {
    pub fn of(
        facts: &Facts,
        exposure: &Exposure<Path>,
        document: Option<&ConformantDocument>,
        until: &str,
    ) -> Self {
        let its = &facts.registration;
        let names = document.filter(|_| exposure.operation.is_none());
        Self {
            exposure: exposure.clone(),
            names: names.map(run::named),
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
    /// Whether ob knows only the path and not the names that were below it.
    fn unknown(&self) -> bool {
        self.exposure.operation.is_none() && self.names.is_none()
    }
    fn calls(&self) -> Calls {
        let none = Names::new();
        calls(&self.exposure, self.names.as_ref().unwrap_or(&none))
    }
    /// The record once these calls are of no more concern, if it says anything
    /// then.
    fn without(mut self, settled: &Calls) -> Option<Self> {
        let path = self.exposure.address.words();
        if self.exposure.operation.is_some() {
            return (!settled.contains_key(path)).then_some(self);
        }
        let Some(names) = &mut self.names else {
            return Some(self);
        };
        names.retain(|name, _| !settled.contains_key(&below(path, name)));
        (!names.is_empty()).then_some(self)
    }
    /// What to ask before `new` has this path as well, and what is left to say
    /// afterwards.
    fn met(mut self, new: &New<'_>, to: &Exposure<Path>) -> Met {
        if !meet(&self.exposure, to) {
            return Met {
                question: None,
                left: Some(self),
            };
        }
        let its = new.registration;
        let same = self.id == its.id || self.is(&its.origin, &its.digest);
        let names = run::named(new.document);
        if self.unknown() && self.digest == its.digest {
            self.names = Some(names.clone());
        }
        let now = calls(to, &names);
        // An alias says that it is the same operation, as its key does.
        let is = |was: &str| Some(new.document.operation_identified_by(was)?.key().to_owned());
        let other: Vec<_> = (self.calls().into_iter())
            .filter_map(|(words, was)| Some((now.get(&words)?, words, was)))
            .filter(|(key, _, was)| !same || is(was).as_ref() != Some(*key))
            .collect();
        let whole = to.operation.is_none();
        // An update can give another application any name later.
        let any = self.unknown() || (whole && !same);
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
        let left = match any && whole {
            true => None,
            false => self.without(&now),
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
    let mut led: Vec<(String, String)> = Vec::new();
    let mut arrives = None;
    for to in paths {
        let mut after = Vec::new();
        for met in left.into_iter().map(|former| former.met(new, to)) {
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
        format!("{led} until {day}")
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
    let settled: Calls = more.iter().flat_map(Former::calls).collect();
    let again = |old: &Former| more.iter().any(|new| new.exposure == old.exposure);
    let left = (all.into_iter()).filter(|old| !(old.unknown() && again(old)));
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
        let former = Former::of(&facts, &at(was.0, was.1), Some(&old), day);
        let new = New {
            registration: &registration("2", if same { "/old" } else { "/new" }, &new),
            document: &new,
        };
        former.met(&new, &at(is.0, is.1)).question.is_some()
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
            let former = Former::of(&facts, &at("shop", None), Some(&one), "");
            let mut new = registration("2", "", document);
            new.origin = is;
            let new = New {
                registration: &new,
                document,
            };
            let to = at("shop", None);
            let asked = former.met(&new, &to).question.is_some();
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
        Former::of(&facts, &at(path.0, path.1), Some(document), "2026-12-24T")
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
        assert!(why.starts_with("ob shop first led to \"one\" of app:it until 2026-12-24, and a "));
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
}
