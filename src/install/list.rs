//! `ob list`: the interfaces in a folder, and where each shortcut leads. It reads
//! files of this disk alone. It asks no service, starts no program and saves
//! nothing.
use super::{
    Answer, Output, Problem, Result,
    interfaces::{operations, run},
    shortcuts, uncoded,
};
use crate::{
    commands, document_limits, findings,
    json::Json,
    obi::{self, Loaded, NotAtHand},
    output::Warning,
    text,
};
use clap::ArgMatches;
use openbindings::{Conformance, VersionDecision, check_version};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use std::{
    borrow::Cow,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

/// What a document of this ob's OpenBindings line turned out to be.
pub(super) enum Judged {
    /// No rule is known to be broken. One that only the network could decide is no
    /// reason to say so.
    Interface {
        name: Option<String>,
        operations: usize,
    },
    /// The first rule it breaks, as `ob validate` gives it.
    Invalid(String),
    /// It is past a limit of this ob, which says nothing of it.
    Unchecked(String),
}
pub(super) fn judged(loaded: &Loaded) -> Judged {
    let validation = &loaded.validation;
    let first = || {
        let shown = findings::shown(loaded);
        let run = findings::runs(&shown).next();
        run.map_or_else(String::new, |run| {
            format!("{}: {}", run[0].finding.rule, findings::run_message(run))
        })
    };
    if validation.report().conclusion == Conformance::NonConformant {
        return Judged::Invalid(first());
    }
    let Some(document) = validation.document() else {
        return Judged::Unchecked(first());
    };
    let root = document.value().view();
    Judged::Interface {
        name: (root.get("name")).and_then(|name| Some(name.as_str()?.into_owned())),
        operations: (root.get("operations"))
            .and_then(|all| all.members())
            .map_or(0, |all| all.len()),
    }
}

/// What the list says of one row.
enum State {
    Judged(Judged),
    /// Of another OpenBindings line, by the version it declares.
    Version(String),
    NoInterface,
    /// A shortcut's file that ob did not look into, and why.
    Unseen(NotAtHand),
    Address,
}
impl State {
    /// None where the content is no interface.
    fn of(name: &str, bytes: Vec<u8>) -> Option<Self> {
        if !claims(&bytes) {
            return None;
        }
        Some(match document_limits::validate(&bytes) {
            Err(refusal) => Self::Version(refusal.declared().to_owned()),
            Ok(validation) => Self::Judged(judged(&Loaded {
                name: name.to_owned(),
                text: bytes.into(),
                validation,
                within: None,
                origin: None,
                by: None,
            })),
        })
    }
    /// The columns TITLE and OPERATIONS. What is no title stands in parentheses.
    fn cells(&self) -> [String; 2] {
        let (said, count) = match self {
            Self::Judged(Judged::Interface { name, operations }) => {
                let title = operations::line(name.as_deref());
                let title = match title.is_empty() {
                    true => "(unnamed)".to_owned(),
                    false => title,
                };
                return [title, operations.to_string()];
            }
            Self::Judged(Judged::Invalid(why)) => (format!("invalid: {why}"), ""),
            Self::Judged(Judged::Unchecked(why)) => (format!("not checked: {why}"), ""),
            Self::Version(version) => (format!("OpenBindings {version}"), ""),
            Self::NoInterface => ("not an interface".to_owned(), ""),
            Self::Address => ("not looked at".to_owned(), ""),
            Self::Unseen(NotAtHand::Missing) => ("file missing".to_owned(), ""),
            Self::Unseen(NotAtHand::Elsewhere) => ("not on this disk".to_owned(), ""),
            Self::Unseen(NotAtHand::Other) => ("not a file".to_owned(), ""),
            Self::Unseen(NotAtHand::TooLarge) => (format!("not looked at: {}", too_large()), ""),
            Self::Unseen(NotAtHand::Unread(error)) => {
                (format!("cannot be read: {}", obi::reason(error)), "")
            }
        };
        [format!("({})", operations::line(Some(&said))), count.into()]
    }
    /// The members of a report's entry, after those that say which row it is.
    fn members(&self) -> Vec<(&'static str, Json)> {
        let (state, more) = match self {
            Self::Judged(Judged::Interface { name, operations }) => {
                let mut more = vec![];
                if let Some(name) = name {
                    more.push(("title", Json::string(name)));
                }
                more.push(("operations", Json::Number(*operations)));
                ("interface", more)
            }
            Self::Judged(Judged::Invalid(why)) => ("invalid", vec![("reason", Json::string(why))]),
            Self::Judged(Judged::Unchecked(why)) => {
                ("not-checked", vec![("reason", Json::string(why))])
            }
            Self::Version(version) => {
                let version = ("openbindings", Json::string(version));
                ("other-version", vec![version])
            }
            Self::NoInterface => ("not-an-interface", vec![]),
            Self::Address => ("not-looked-at", vec![]),
            Self::Unseen(NotAtHand::Missing) => ("missing", vec![]),
            Self::Unseen(NotAtHand::Elsewhere) => ("not-on-this-disk", vec![]),
            Self::Unseen(NotAtHand::Other) => ("not-a-file", vec![]),
            Self::Unseen(NotAtHand::TooLarge) => {
                ("not-looked-at", vec![("reason", Json::string(too_large()))])
            }
            Self::Unseen(NotAtHand::Unread(error)) => (
                "not-readable",
                vec![("reason", Json::string(obi::reason(error)))],
            ),
        };
        std::iter::once(("state", Json::string(state)))
            .chain(more)
            .collect()
    }
}

fn too_large() -> String {
    format!("larger than {} MiB", document_limits::BYTES >> 20)
}

/// Whether a text says that it is an interface: a JSON object with a member
/// `openbindings` whose value is a version (OBI-03). In a text that is no JSON, such
/// as a file while somebody writes it, that member can stand anywhere.
fn claims(bytes: &[u8]) -> bool {
    match serde_json::from_slice::<Top>(bytes) {
        Ok(Top(claims)) => claims,
        // Another kind of value fails here too, and that alone says nothing. A text that
        // only passes over what it reads does not see each fault in a member name.
        Err(error) => {
            (error.is_syntax()
                || error.is_eof()
                || serde_json::from_slice::<IgnoredAny>(bytes).is_err())
                && claims_somewhere(bytes)
        }
    }
}
fn is_version(text: &str) -> bool {
    check_version(text) != VersionDecision::Malformed
}
struct Top(bool);
impl<'de> Deserialize<'de> for Top {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Top;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Top, A::Error> {
                let mut claims = false;
                while let Some(name) = map.next_key::<Cow<'de, str>>()? {
                    if name == "openbindings" {
                        let value: serde_json::Value = map.next_value()?;
                        claims |= value.as_str().is_some_and(is_version);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(Top(claims))
            }
        }
        deserializer.deserialize_map(Members)
    }
}
fn claims_somewhere(bytes: &[u8]) -> bool {
    const MEMBER: &[u8] = b"\"openbindings\"";
    let value = |rest: &[u8]| {
        let rest = rest.trim_ascii_start().strip_prefix(b":")?;
        let rest = rest.trim_ascii_start().strip_prefix(b"\"")?;
        let end = rest.iter().position(|byte| *byte == b'"')?;
        std::str::from_utf8(&rest[..end]).ok().map(is_version)
    };
    let mut rest = bytes;
    while let Some(at) = (rest.windows(MEMBER.len())).position(|here| here == MEMBER) {
        rest = &rest[at + MEMBER.len()..];
        if value(rest) == Some(true) {
            return true;
        }
    }
    false
}

/// Whether the folder part looks at a file of this name.
fn is_looked_at(name: &str) -> bool {
    let bytes = name.as_bytes();
    let ending = bytes.len().checked_sub(".json".len());
    ending.is_some_and(|at| bytes[at..].eq_ignore_ascii_case(b".json"))
}

/// The interfaces that lie in the folder itself, by the names of their files.
fn in_folder(
    folder: &Path,
    warnings: &mut Vec<Warning>,
) -> std::result::Result<Vec<(OsString, State)>, NotAtHand> {
    let (mut found, mut elsewhere) = (vec![], 0);
    let (mut large, mut unread) = (vec![], vec![]);
    for entry in obi::folder_at_hand(folder)? {
        let name = entry.map_err(NotAtHand::Unread)?.file_name();
        let shown = name.to_string_lossy();
        if !is_looked_at(&shown) {
            continue;
        }
        match obi::at_hand(&folder.join(&name)) {
            Ok(bytes) => {
                let state = State::of(&shown, bytes);
                found.extend(state.map(|state| (name.clone(), state)));
            }
            Err(NotAtHand::Elsewhere) => elsewhere += 1,
            Err(NotAtHand::TooLarge) => large.push(text::name(&shown).into_owned()),
            Err(NotAtHand::Unread(error)) => {
                unread.push(format!("{}: {}", text::name(&shown), obi::reason(&error)));
            }
            Err(NotAtHand::Missing | NotAtHand::Other) => {}
        }
    }
    found.sort_by(|(one, _), (two, _)| one.cmp(two));
    let files = |count| match count {
        1 => "1 .json file here".to_owned(),
        _ => format!("{count} .json files here"),
    };
    if elsewhere > 0 {
        warnings.push(Warning::new(format!(
            "did not look at {}, whose content is not on this disk",
            files(elsewhere)
        )));
    }
    let mut named = |what: String, mut lines: Vec<String>| {
        const SHOWN: usize = 5;
        if lines.is_empty() {
            return;
        }
        lines.sort();
        let mut warning = Warning::new(what);
        for line in lines.iter().take(SHOWN) {
            warning.detail(line.as_str());
        }
        if lines.len() > SHOWN {
            warning.detail(format!("{} more", lines.len() - SHOWN));
        }
        warnings.push(warning);
    };
    let what = format!("did not look at {}, {}", files(large.len()), too_large());
    named(what, large);
    named(format!("could not read {}", files(unread.len())), unread);
    Ok(found)
}

/// Where a shortcut leads, as far as this disk tells.
fn led_to(target: &str) -> State {
    if obi::is_url(target) {
        return State::Address;
    }
    match obi::at_hand(Path::new(target)) {
        Ok(bytes) => State::of(target, bytes).unwrap_or(State::NoInterface),
        Err(why) => State::Unseen(why),
    }
}

pub(super) fn list(args: &ArgMatches, json: bool) -> Result<Answer> {
    let given = args.get_one::<String>("folder").map(String::as_str);
    let mut warnings = vec![];
    let folder = folder(given);
    let here = folder.and_then(|folder| {
        let found = in_folder(&folder, &mut warnings);
        let found = found.map_err(|why| unseen(given.unwrap_or("."), &why))?;
        Ok((folder, found))
    });
    let here = match here {
        Ok(here) => Some(here),
        Err(problem) if given.is_some() => return Err(problem),
        // The shortcuts are still worth a look.
        Err(problem) => {
            warnings.push(Warning::new(problem.message));
            None
        }
    };
    // With a folder, that folder alone.
    let from_anywhere = match given {
        Some(_) => None,
        None => {
            let all = shortcuts::all()
                .map_err(|problem| problem.hint("ob list . shows this folder alone".into()))?;
            warnings.extend(all.keys().filter_map(|word| hidden(word)));
            let led = |(word, target): (String, String)| {
                let state = led_to(&target);
                (word, target, state)
            };
            Some(all.into_iter().map(led).collect::<Vec<_>>())
        }
    };
    let output = if json {
        Output::Report(report(here, from_anywhere))
    } else {
        Output::Text(shown(given, here.map(|(_, found)| found), from_anywhere))
    };
    let mut answer = Answer::text(String::new()).warnings(warnings);
    answer.output = output;
    Ok(answer)
}

fn folder(given: Option<&str>) -> Result<PathBuf> {
    let given = given.unwrap_or(".");
    if given.is_empty() {
        return Err(uncoded(
            "the folder argument is empty, so it names no folder",
        ));
    }
    if obi::is_url(given) {
        let message = "ob list looks into a folder of this computer, not at an address";
        return Err(uncoded(message).hint("ob show <url> shows one interface".into()));
    }
    std::path::absolute(given).map_err(|error| unseen(given, &NotAtHand::Unread(error)))
}
fn unseen(folder: &str, why: &NotAtHand) -> Problem {
    let folder = match folder {
        "." => "this folder".into(),
        _ => text::name(folder),
    };
    match why {
        NotAtHand::Missing => uncoded(format!("{folder} does not exist")),
        NotAtHand::Other | NotAtHand::TooLarge => uncoded(format!("{folder} is not a folder"))
            .hint("ob show <obi> shows what one file describes".into()),
        NotAtHand::Elsewhere => uncoded(format!(
            "{folder} is not on this disk, and ob list looks nowhere else"
        )),
        NotAtHand::Unread(error) => {
            uncoded(format!("cannot read {folder}: {}", obi::reason(error)))
        }
    }
}
/// A shortcut that something else goes before, since it came later.
fn hidden(word: &str) -> Option<Warning> {
    let (why, free) = match run::holder(word) {
        Some((leads, free)) => (leads, format!("{free}. Or give the shortcut another word")),
        None => {
            commands::root().find_subcommand(word)?;
            let free = format!(
                "use ob shortcut add with a free word and the original location, verify it, then run ob shortcut remove {word}"
            );
            (format!("{word} is a command of ob"), free)
        }
    };
    Some(Warning::new(format!("the shortcut {word} is not used: {why}")).hints(vec![free]))
}

type Row = (String, String, State);

fn shown(
    given: Option<&str>,
    here: Option<Vec<(OsString, State)>>,
    from_anywhere: Option<Vec<Row>>,
) -> String {
    let rows = |heading: &[&str], rows: Vec<Vec<String>>| {
        let heading = heading.iter().map(|cell| (*cell).to_owned()).collect();
        let mut all = vec![heading];
        all.extend(rows);
        for row in &mut all {
            row[0].insert_str(0, "  ");
        }
        operations::rows_of(all)
    };
    let mut out = match given {
        None => "In this folder\n".to_owned(),
        Some(folder) => format!("In {}\n", text::name(folder)),
    };
    if here.is_none() {
        out.push_str("  (not looked at)\n");
    } else if here.as_ref().is_some_and(Vec::is_empty) {
        out.push_str("  No interface in a .json file. ob init tasks.obi.json starts one.\n");
    } else {
        let row = |(name, state): (OsString, State)| {
            let [title, count] = state.cells();
            let name = name.to_string_lossy();
            vec![text::name(&name).into_owned(), title, count]
        };
        out.push_str(&rows(
            &["FILE", "TITLE", "OPERATIONS"],
            here.into_iter().flatten().map(row).collect(),
        ));
    }
    let Some(shortcuts) = from_anywhere else {
        return out;
    };
    out.push_str("\nFrom anywhere\n");
    if shortcuts.is_empty() {
        out.push_str("  No shortcuts. ob shortcut add <word> <file or address> makes one.\n");
        return out;
    }
    let row = |(word, target, state): Row| {
        let [title, count] = state.cells();
        vec![word, title, count, shortcuts::shown(&target)]
    };
    out.push_str(&rows(
        &["SHORTCUT", "TITLE", "OPERATIONS", "FILE"],
        shortcuts.into_iter().map(row).collect(),
    ));
    out
}

fn report(
    here: Option<(PathBuf, Vec<(OsString, State)>)>,
    from_anywhere: Option<Vec<Row>>,
) -> crate::json::Members {
    let row = |(name, state): (OsString, State)| {
        let mut members = vec![("file", Json::string(name.to_string_lossy()))];
        members.extend(state.members());
        Json::Object(members)
    };
    let mut members = vec![];
    // Without them, ob could not look into the folder.
    if let Some((folder, found)) = here {
        members.push(("folder", Json::string(folder.to_string_lossy())));
        members.push((
            "interfaces",
            Json::Array(found.into_iter().map(row).collect()),
        ));
    }
    if let Some(shortcuts) = from_anywhere {
        let row = |(word, target, state): Row| {
            let place = if obi::is_url(&target) {
                "address"
            } else {
                "path"
            };
            let target = Json::string(obi::reported(&target));
            let mut members = vec![("word", Json::string(word)), (place, target)];
            members.extend(state.members());
            Json::Object(members)
        };
        let shortcuts = shortcuts.into_iter().map(row).collect();
        members.push(("shortcuts", Json::Array(shortcuts)));
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_member_and_its_value_say_what_an_interface_is() {
        for (text, is_one) in [
            (r#"{"openbindings":"0.2.0"}"#, true),
            (r#" { "a": [1], "openbindings" : "0.1.0" }"#, true),
            (r#"{"openbindings":"9.9.9-draft.1+b"}"#, true),
            ("{\"open\\u0062indings\":\"0.2.0\"}", true),
            (r#"{"openbindings":{"folder":"api"}}"#, false),
            (r#"{"openbindings":"yes"}"#, false),
            (r#"{"openbindings":"0.2"}"#, false),
            (r#"{"openbindings":0.2}"#, false),
            (r#"{"openbindings":["0.2.0"]}"#, false),
            (r#"{"openapi":"3.1.0"}"#, false),
            // Whole JSON tells for certain, so only its own member counts.
            (r#"{"config":{"openbindings":"0.2.0"}}"#, false),
            (r#"[{"openbindings":"0.2.0"}]"#, false),
            (r#"["0.2.0"]"#, false),
            (r#""openbindings""#, false),
            // Broken JSON does not. Neither does one whose member name is no Unicode.
            (
                r#"{"openbindings":"0.2.0","operations":{},"\ud800":1}"#,
                true,
            ),
            (r#"{"\ud800":1,"openbindings":"0.2.0"}"#, true),
            (r#"{"openbindings":"yes","\ud800":1}"#, false),
            (r#"{"openbindings":"0.2.0","#, true),
            (r#"{"a":1,,"openbindings" : "0.2.0"}"#, true),
            (r#"{"openbindings":"0.2.0"} x"#, true),
            (r#"{"openbindings":{},"x":{"openbindings":"0.2.0""#, true),
            (r#"{"openbindings":"yes""#, false),
            (r#"{"openbindings":"0.2.0"#, false),
            (r#"{"openbindings""#, false),
            ("", false),
            ("openbindings: 0.2.0", false),
        ] {
            assert_eq!(claims(text.as_bytes()), is_one, "{text}");
        }
        // Neither a deep text nor bytes that are no text stop the look.
        let deep = format!("{{\"a\":{}", "[".repeat(200_000));
        assert!(!claims(deep.as_bytes()));
        assert!(claims(b"{\"openbindings\":\"0.2.0\",\"name\":\"\xff\"}"));
        assert!(claims(
            b"{\"openbindings\":\"0.2.0\",\"operations\":{},\"caf\xe9\":1}"
        ));
    }

    #[test]
    fn the_ending_says_which_files_are_looked_at() {
        for (name, looked_at) in [
            ("orders.obi.json", true),
            ("ORDERS.JSON", true),
            ("a.Json", true),
            (".json", true),
            ("json", false),
            ("orders.json5", false),
            ("orders.json.bak", false),
            ("orders.obi", false),
            ("é", false),
            ("", false),
        ] {
            assert_eq!(is_looked_at(name), looked_at, "{name}");
        }
    }
}
