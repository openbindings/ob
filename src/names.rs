//! A name typed for something a document or a report holds that identifies
//! nothing (spine, R4; STYLE S3 and S4's name-not-found row; 'ob help
//! documents', "Names"), in one form for every command: a did-you-mean when
//! one name is close; otherwise how many there are and each of them on a
//! detail line, or past a screenful the command that lists them.
use crate::text;

/// Up to this many names are listed when the name typed is close to none.
pub(crate) const LISTED: usize = 20;

/// The most edits a suggestion may be from the name typed, however long the
/// name: a third of a name of 32 characters is ten, and ten edits turn
/// `get_file_api_files__file_id__get` into another operation, not a typo of
/// it (spine, R4; choice 79).
pub(crate) const MOST_EDITS: usize = 3;

/// The edits a suggestion may be from a name of `length` characters: a
/// third of it, at least one and at most [MOST_EDITS] (spine, R4).
pub(crate) fn edits_allowed(length: usize) -> usize {
    (length / 3).clamp(1, MOST_EDITS)
}

/// The name among `candidates` to suggest for `name`: the closest within a
/// third of its length in edits, at least one and at most three
/// ([edits_allowed]), an adjacent transposition counting as one edit, where the
/// edits leave something the two have in common (one edit turns any name of
/// one character into any other, which says nothing of what was meant);
/// otherwise the only candidate that ends with `name` after a dot, as a
/// qualified key typed by its last segments (`get` for
/// `openbindings.document-store.get`, e2e4-dogfood F8).
pub(crate) fn closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let close = close(name, candidates);
    let best = close.edits.into_iter().min_by_key(|(d, _)| *d);
    best.map(|(_, c)| c).or(close.suffixed)
}

/// The one name among `candidates` that is close to `name`, by [closest]'s
/// test: none where two are, however much closer one of them is. A finding is
/// about a document nobody is typing, and the name it was to hold may be the
/// farther one (choice 74, item 6).
pub(crate) fn only_close<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let close = close(name, candidates);
    let mut names = close.edits.into_iter().map(|(_, c)| c);
    match names.next() {
        Some(first) => names.all(|other| other == first).then_some(first),
        None => close.suffixed,
    }
}

/// What is close to a name, each with its edits, and the only candidate that
/// ends with the name after a dot.
struct Close<'a> {
    edits: Vec<(usize, &'a str)>,
    suffixed: Option<&'a str>,
}

fn close<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Close<'a> {
    let length = name.chars().count();
    let threshold = edits_allowed(length);
    let mut edits = Vec::new();
    // None while no candidate ends with the name; Some(None) once two do.
    let mut suffixed: Option<Option<&str>> = None;
    for candidate in candidates {
        // A distance is at least the difference in length.
        let other = candidate.chars().count();
        if other.abs_diff(length) <= threshold {
            let d = distance(name, candidate);
            if d <= threshold && d < other.max(length) {
                edits.push((d, candidate));
            }
        }
        if !name.is_empty()
            && candidate
                .strip_suffix(name)
                .is_some_and(|rest| rest.ends_with('.'))
        {
            suffixed = Some(match suffixed {
                None => Some(candidate),
                Some(_) => None,
            });
        }
    }
    Close {
        edits,
        suffixed: suffixed.flatten(),
    }
}

/// Every close kind to suggest for `typed`, which none of them is: the same
/// kind in another case or at another version; then each kind one of whose
/// words is the typed name (`openapi` for `com.acme.openapi@1` and for
/// `local.openapi-3.1.r3`); then near spellings, within a third of the
/// kind's longest word in edits, at most three ([edits_allowed]). Kinds are
/// still compared whole: a suggestion is never used in place of the kind
/// given.
pub(crate) fn close_kinds<'a>(
    typed: &str,
    kinds: impl IntoIterator<Item = &'a str>,
) -> Vec<&'a str> {
    fn unversioned(kind: &str) -> &str {
        kind.rsplit_once('@').map_or(kind, |(name, _)| name)
    }
    /// The words of a kind's name a person may type for it: the parts after
    /// the first, without its version, split at `.` and `-`, that hold a
    /// letter. The first part names who defined the kind, and an edition's
    /// numbers say nothing of which kind is meant (`com.acme.rest@1` is not
    /// `com.acme.soap@1`).
    fn words(kind: &str) -> impl Iterator<Item = &str> {
        let name = unversioned(kind);
        let rest = name.split_once('.').map_or(name, |(_, rest)| rest);
        rest.split(['.', '-'])
            .filter(|word| word.chars().any(|c| c.is_ascii_alphabetic()))
    }

    let typed = typed.to_ascii_lowercase();
    let mut seen = std::collections::HashSet::new();
    let mut ranked: Vec<_> = kinds
        .into_iter()
        .filter(|kind| seen.insert(*kind))
        .filter_map(|kind| {
            let lower = kind.to_ascii_lowercase();
            if lower == typed || unversioned(&lower) == unversioned(&typed) {
                return Some((0, 0, kind));
            }
            if words(&lower).any(|word| word == unversioned(&typed)) {
                return Some((1, 0, kind));
            }
            let edits = distance(&typed, &lower);
            let longest = words(&lower).map(|word| word.chars().count()).max();
            let allowed = edits_allowed(longest.unwrap_or(0));
            (edits <= allowed && edits < lower.chars().count().max(typed.chars().count()))
                .then_some((2, edits, kind))
        })
        .collect();
    ranked.sort_by_key(|&(tier, edits, _)| (tier, edits));
    ranked.into_iter().map(|(_, _, kind)| kind).collect()
}

/// The optimal string alignment distance between two names, in characters:
/// insertions, deletions, substitutions, and transpositions of adjacent
/// characters (`frist` is one edit from `first`), as git and clap count a
/// typo for their suggestions.
pub(crate) fn distance(a: &str, b: &str) -> usize {
    // Equal leading and trailing characters cannot affect the distance.
    fn matching_bytes(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
        a.zip(b)
            .take_while(|(left, right)| left == right)
            .map(|(ch, _)| ch.len_utf8())
            .sum()
    }
    let first = matching_bytes(a.chars(), b.chars());
    let (a, b) = (&a[first..], &b[first..]);
    let last = matching_bytes(a.chars().rev(), b.chars().rev());
    let a: Vec<char> = a[..a.len() - last].chars().collect();
    let b: Vec<char> = b[..b.len() - last].chars().collect();
    // Three rows of the table: two back, the last, and the one being filled.
    let mut before = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut row = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        row[0] = i;
        for j in 1..=b.len() {
            let substitution = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut d = substitution.min(previous[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row[j] = d;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    previous[b.len()]
}

/// The keys of the map `map` of a document's root, in document order.
pub(crate) fn keys<'a>(root: openbindings::JsonRef<'a>, map: &str) -> Vec<&'a str> {
    root.get(map)
        .and_then(|map| map.members())
        .into_iter()
        .flatten()
        .filter_map(|member| member.name.as_str().map(member_name))
        .collect()
}

/// A member name as the document holds it. A member name has no byte
/// backing, so the SDK always lends it from the document.
pub(crate) fn member_name(name: std::borrow::Cow<'_, str>) -> &str {
    match name {
        std::borrow::Cow::Borrowed(name) => name,
        std::borrow::Cow::Owned(_) => unreachable!("a member name has no byte backing"),
    }
}

/// A name that identifies several operations, which OBI-05 rules out, in the
/// words every command refuses it in (STYLE S4).
pub(crate) fn ambiguous(name: &str, keys: &[&str]) -> String {
    let many = match keys.len() {
        2 => "two".to_owned(),
        n => n.to_string(),
    };
    format!(
        "{} identifies {many} operations (OBI-05): {}",
        crate::json::quoted(name),
        text::visible(&keys.join(", "))
    )
}

/// What there is, for a name close to none of it.
pub(crate) struct There<'a> {
    /// What holds the names, as the clause names it: `it` for the document
    /// or the part the message names, or `the pull`.
    pub(crate) holder: &'a str,
    /// What each name names, singular and plural: `("operation", "operations")`.
    pub(crate) noun: (&'a str, &'a str),
    /// Every name there is, in order.
    pub(crate) names: &'a [&'a str],
    /// The command that lists them, given in place of more than [LISTED];
    /// without one, every name is listed.
    pub(crate) list: Option<String>,
}

/// The fallback's parts, for a caller that composes its own error.
pub(crate) struct Fallback {
    /// Joins the error's sentence, before any code: `; it has 4 operations`,
    /// or `; the pull has no proposals`.
    pub(crate) clause: String,
    /// The names, one per detail line (STYLE S2), each visible and bare;
    /// the caller indents them as its error prints detail lines.
    pub(crate) details: Vec<String>,
    /// The command that lists the names, for a list too long to give.
    pub(crate) hint: Option<String>,
}

pub(crate) const AMBIGUOUS_OPERATION: &str =
    "select an operation by its key or remove the shared alias";

pub(crate) const CHOOSE_OPERATION: &str =
    "choose a listed operation or give the document that declares the intended operation";

impl There<'_> {
    pub(crate) fn fallback(&self) -> Fallback {
        let mut fallback = self.fallback_marked(|_| None);
        if self.noun.0 == "operation" && fallback.hint.is_none() && !fallback.details.is_empty() {
            fallback.hint = Some(CHOOSE_OPERATION.into());
        }
        fallback
    }
    /// [There::fallback], each listed name followed by the fact `mark` gives
    /// for it, if any, in parentheses: `acme.tasks.deleteTask (no binding)`.
    pub(crate) fn fallback_marked<'m>(&self, mark: impl Fn(&str) -> Option<&'m str>) -> Fallback {
        let (one, many) = self.noun;
        let n = self.names.len();
        let holder = text::visible(self.holder);
        let clause = match n {
            0 => format!("; {holder} has no {many}"),
            1 => format!("; {holder} has 1 {one}"),
            _ => format!("; {holder} has {n} {many}"),
        };
        let hint = self
            .list
            .as_ref()
            .filter(|_| n > LISTED)
            .map(|list| format!("{list} lists them"));
        let details = if hint.is_some() {
            Vec::new()
        } else {
            self.names
                .iter()
                .map(|name| match mark(name) {
                    Some(fact) => format!("{} ({fact})", text::visible(name)),
                    None => text::visible(name).into_owned(),
                })
                .collect()
        };
        Fallback {
            clause,
            details,
            hint: hint.or_else(|| match (n, one, &self.list) {
                (0, "source", _) => Some("add a source with ob source add, or choose a document that contains the source".into()),
                (0, "operation" | "binding" | "schema" | "dependency", _) => Some(format!("add the {one} to the document or choose a document that contains it")),
                _ => None,
            }),
        }
    }
}

/// A part a command takes by name: its map and key, and for a binding the
/// key of the operation it names.
pub(crate) struct Part<'a> {
    pub(crate) map: &'a str,
    pub(crate) key: &'a str,
    pub(crate) operation: Option<&'a str>,
}

/// What a name for a part that names none may have meant, beyond a typo
/// ([closest]), among the `parts` a command takes ('ob help documents',
/// "Names"; choice 74, item 5). It is only ever suggested, never taken as
/// given: guessing would act on a part the user did not name. Each case
/// rests on a name the document holds exactly as typed, which is surer
/// than an edit distance, so a caller offers it before a typo's match.
///
/// - A reference spelling, `#/schemas/Token` or `/schemas/Token`, or a
///   pointer below a part, `schemas/Task/properties/title`, means the part
///   it starts with: `schemas/Task`.
/// - A bare name, which names a part of `bare` (operations, where a command
///   takes any part; bindings, for `--add`), that is the key of exactly one
///   part of another map means it: `schemas/Token` for `Token`.
/// - A binding named by its operation's key, `bindings/completeTask` or,
///   where `bare` is bindings, `createTask`, means that operation's one
///   binding, when it has exactly one: `createTask.httpApi`.
///
/// The part comes back as it would be typed: bare when it is in `bare` and
/// the name was typed bare, otherwise `<map>/<key>`.
pub(crate) fn meant(typed: &str, bare: &str, parts: &[Part<'_>]) -> Option<String> {
    let fragment = typed.strip_prefix('#');
    let reference = fragment.unwrap_or(typed);
    let tokens: Vec<String> = match reference.strip_prefix('/') {
        // An RFC 6901 pointer: each token decoded.
        Some(pointer) => pointer
            .split('/')
            .map(|t| t.replace("~1", "/").replace("~0", "~"))
            .collect(),
        None => reference.split('/').map(str::to_owned).collect(),
    };
    let spelled = fragment.is_some() || reference.starts_with('/') || tokens.len() > 2;
    let label = |part: &Part<'_>| format!("{}/{}", part.map, part.key);
    match tokens.as_slice() {
        [map, key, ..] if spelled => parts
            .iter()
            .find(|p| p.map == map && p.key == key)
            .map(label),
        [key] if !spelled => one(parts.iter().filter(|p| p.map != bare && p.key == key))
            .map(label)
            .or_else(|| {
                (bare == "bindings")
                    .then(|| one_binding(parts, key))
                    .flatten()
                    .map(|p| p.key.to_owned())
            }),
        [map, key] if !spelled && map == "bindings" => one_binding(parts, key).map(label),
        _ => None,
    }
}
/// The operation's name that `typed`, given where a command takes an
/// operation's name, spells in a part's or a reference's shape:
/// `operations/health`, `#/operations/health`, `/operations/health`, or a
/// pointer below it, `/operations/health/input`, all mean `health`, the
/// form that argument takes (spine, R4; choice 79). It is only ever
/// suggested, where it identifies an operation, never taken as given.
pub(crate) fn operation_meant(typed: &str) -> Option<String> {
    let reference = typed.strip_prefix('#').unwrap_or(typed);
    let pointer = reference.strip_prefix('/');
    let token = pointer
        .unwrap_or(reference)
        .strip_prefix("operations/")?
        .split('/')
        .next()?;
    Some(match pointer {
        // An RFC 6901 token, decoded.
        Some(_) => token.replace("~1", "/").replace("~0", "~"),
        None => token.to_owned(),
    })
}

/// The one part `found` yields, if it yields exactly one.
fn one<'p, 'a>(mut found: impl Iterator<Item = &'p Part<'a>>) -> Option<&'p Part<'a>> {
    let first = found.next()?;
    found.next().is_none().then_some(first)
}
/// The one binding among `parts` of the operation keyed `operation`.
fn one_binding<'p, 'a>(parts: &'p [Part<'a>], operation: &str) -> Option<&'p Part<'a>> {
    one(parts
        .iter()
        .filter(|p| p.map == "bindings" && p.operation == Some(operation)))
}

/// The refusal of `typed`, a name for one of `parts` that names none, with
/// `bare` the map a name without one names: `message`, then a did-you-mean
/// naming the part it may have meant ([meant]), or the closest of what
/// `there` lists, the name typed with or without `bare`'s map, or what
/// there is ([unknown]).
pub(crate) fn unknown_part(
    message: &str,
    typed: &str,
    bare: &str,
    parts: &[Part<'_>],
    there: &There<'_>,
) -> String {
    if let Some(meant) = meant(typed, bare, parts) {
        return format!("{message}\nhint: did you mean {}?", text::visible(&meant));
    }
    let name = typed
        .strip_prefix(bare)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(typed);
    unknown(message, name, there.names.iter().copied(), there)
}

/// The refusal of `name`, which identifies nothing: `message`, then a
/// did-you-mean naming the closest of `candidates`, or what there is.
pub(crate) fn unknown<'a>(
    message: &str,
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    there: &There<'_>,
) -> String {
    let mut out = message.to_owned();
    if let Some(close) = closest(name, candidates) {
        out.push_str(&format!("\nhint: did you mean {}?", text::visible(close)));
        return out;
    }
    let Fallback {
        clause,
        details,
        hint,
    } = there.fallback();
    out.push_str(&clause);
    for line in details {
        out.push_str("\n  ");
        out.push_str(&line);
    }
    if let Some(hint) = hint {
        out.push_str(&format!("\nhint: {hint}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transposition_is_one_edit() {
        assert_eq!(distance("frist", "first"), 1);
        assert_eq!(distance("ab", "ba"), 1);
        assert_eq!(distance("ca", "abc"), 3);
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("é", "é🍎"), 1);
        assert_eq!(closest("frist", ["first"]), Some("first"));
    }

    /// A third of a long name is no typo: closeness stops at three edits,
    /// for names and for kinds (R4, choice 79).
    #[test]
    fn a_suggestion_is_at_most_three_edits_away() {
        let get = "get_file_api_files__file_id__get";
        let delete = "delete_file_api_files__file_id__delete";
        assert_eq!(distance(get, delete), 8);
        assert_eq!(closest(get, [delete]), None);
        assert_eq!(only_close(get, [delete]), None);
        assert_eq!(closest("get_file_api_files__fileid__get", [get]), Some(get));
        assert_eq!(closest("gt_fil_api_files__fileid__get", [get]), Some(get));
        assert_eq!(closest("gt_fil_ap_files__fileid__get", [get]), None);
        assert_eq!(
            [1, 2, 3, 5, 6, 9, 12, 30].map(edits_allowed),
            [1, 1, 1, 1, 2, 3, 3, 3]
        );
        let kinds = ["com.acme.inventory-service@1"];
        assert_eq!(
            close_kinds("com.acme.inventry-srvice@1", kinds),
            vec![kinds[0]]
        );
        assert!(close_kinds("com.acme.invntry-srvce@1", kinds).is_empty());
    }

    #[test]
    fn an_operation_named_in_a_parts_or_a_references_shape_means_its_name() {
        for typed in [
            "operations/health",
            "#/operations/health",
            "/operations/health",
            "/operations/health/input",
        ] {
            assert_eq!(operation_meant(typed).as_deref(), Some("health"), "{typed}");
        }
        assert_eq!(operation_meant("/operations/a~1b").as_deref(), Some("a/b"));
        assert_eq!(operation_meant("health"), None);
        assert_eq!(operation_meant("schemas/health"), None);
    }

    #[test]
    fn a_suggestion_has_something_in_common_with_the_name() {
        // One edit replaces the whole of a name of one character (D3).
        assert_eq!(closest("b", ["a"]), None);
        assert_eq!(closest("é", ["e"]), None);
        assert_eq!(closest("", ["a"]), None);
        assert_eq!(closest("b", ["ab"]), Some("ab"));
        assert_eq!(closest("ab", ["a"]), Some("a"));
        assert_eq!(closest("ab", ["cd", "ac"]), Some("ac"));
        assert_eq!(closest("ab", ["ba"]), Some("ba"));
        assert_eq!(closest("xyz", ["abc"]), None);
    }

    /// A name typed gets the nearest (R4); a finding's, only a name that is
    /// close alone (choice 74, item 6).
    #[test]
    fn a_finding_is_answered_only_by_a_name_that_is_close_alone() {
        let keys = ["Payment", "PaymentIdent"];
        assert_eq!(closest("PaymentId", keys), Some("Payment"));
        assert_eq!(only_close("PaymentId", keys), None);
        assert_eq!(closest("getA3", ["getA1", "getA2"]), Some("getA1"));
        assert_eq!(only_close("getA3", ["getA1", "getA2"]), None);
        // A key the document repeats is one name.
        assert_eq!(only_close("getA3", ["getA1", "getA1"]), Some("getA1"));
        assert_eq!(only_close("getA", ["getA1", "x.getA"]), Some("getA1"));
        assert_eq!(only_close("get", ["put", "x.get"]), Some("x.get"));
        assert_eq!(only_close("get", ["y.get", "x.get"]), None);
        assert_eq!(only_close("xyz", ["abc"]), None);
    }

    #[test]
    fn a_kind_is_suggested_by_its_own_name() {
        let kinds = [
            "example.openapi@1",
            "com.acme.soap@1",
            "q1",
            "example.openapi@1",
        ];
        let closest = |typed| close_kinds(typed, kinds).first().copied();
        assert_eq!(closest("EXAMPLE.OPENAPI@1"), Some("example.openapi@1"));
        assert_eq!(closest("example.openapi@2"), Some("example.openapi@1"));
        assert_eq!(closest("example.openapi"), Some("example.openapi@1"));
        assert_eq!(closest("openapi"), Some("example.openapi@1"));
        assert_eq!(closest("Openapi@1"), Some("example.openapi@1"));
        assert_eq!(closest("example.opnapi@1"), Some("example.openapi@1"));
        assert_eq!(closest("example.opnepi@1"), Some("example.openapi@1"));
        assert_eq!(closest("com.acme.sopa@1"), Some("com.acme.soap@1"));
        assert_eq!(closest("q2"), Some("q1"));
        // Only the namespace and the version are alike, or nothing is (D3).
        assert_eq!(closest("com.acme.rest@1"), None);
        assert_eq!(closest("example.grpc@1"), None);
        assert_eq!(closest("xy"), None);
        assert_eq!(closest("x"), None);
        assert_eq!(
            close_kinds("rest", ["a.rest@1", "b.rest@1", "a.rest@1"]),
            ["a.rest@1", "b.rest@1"]
        );
        assert_eq!(
            close_kinds(
                "openapi",
                [
                    "com.acme.openapi@1",
                    "local.openapi-3.1.r3",
                    "local.openapi-3.0.r3"
                ]
            ),
            [
                "com.acme.openapi@1",
                "local.openapi-3.1.r3",
                "local.openapi-3.0.r3"
            ]
        );
    }

    #[test]
    fn a_unique_dotted_suffix_is_suggested() {
        let keys = [
            "openbindings.document-store.get",
            "openbindings.document-store.put",
        ];
        assert_eq!(closest("get", keys), Some(keys[0]));
        assert_eq!(closest("document-store.put", keys), Some(keys[1]));
        // Two keys end with it, or one only without the dot: no suggestion.
        assert_eq!(closest("get", ["a.get", "b.get"]), None);
        assert_eq!(closest("get", ["budget"]), None);
        // A close name wins over a suffix.
        assert_eq!(closest("gte", ["get", "a.gte"]), Some("get"));
    }

    #[test]
    fn a_name_that_names_another_part_exactly_is_suggested_never_taken() {
        let part = |map, key, operation| Part {
            map,
            key,
            operation,
        };
        let parts = [
            part("operations", "createTask", None),
            part("operations", "completeTask", None),
            part("schemas", "Token", None),
            part("schemas", "Task", None),
            part("sources", "Task", None),
            part("bindings", "createTask.http", Some("createTask")),
            part("bindings", "createTask.mcp", Some("createTask")),
            part("bindings", "completeTask.http", Some("completeTask")),
        ];
        let meant = |typed| meant(typed, "operations", &parts);
        // A bare name that is the key of exactly one part of another map.
        assert_eq!(meant("Token").as_deref(), Some("schemas/Token"));
        assert_eq!(meant("Task"), None, "two maps hold Task");
        // A reference spelling, or a pointer below a part: the part it
        // starts with.
        assert_eq!(meant("#/schemas/Token").as_deref(), Some("schemas/Token"));
        assert_eq!(meant("/schemas/Token").as_deref(), Some("schemas/Token"));
        assert_eq!(
            meant("schemas/Task/properties/title").as_deref(),
            Some("schemas/Task")
        );
        assert_eq!(meant("#/schemas/Nope"), None);
        // A binding named by its operation's key: the operation's one binding.
        assert_eq!(
            meant("bindings/completeTask").as_deref(),
            Some("bindings/completeTask.http")
        );
        assert_eq!(meant("bindings/createTask"), None, "createTask has two");
        // Where a bare name names a binding, the suggestion stays bare.
        let added = [part("bindings", "createTask.httpApi", Some("createTask"))];
        assert_eq!(
            super::meant("createTask", "bindings", &added).as_deref(),
            Some("createTask.httpApi")
        );
        assert_eq!(super::meant("nope", "bindings", &added), None);
    }

    #[test]
    fn the_fallback_counts_and_lists_or_gives_the_list_command() {
        let names = ["createTask", "listTasks"];
        let there = There {
            holder: "it",
            noun: ("operation", "operations"),
            names: &names,
            list: Some("ob show tasks.obi.json".into()),
        };
        assert_eq!(
            unknown(
                "no operation named \"zz\" in tasks.obi.json",
                "zz",
                names,
                &there
            ),
            "no operation named \"zz\" in tasks.obi.json; it has 2 operations\n  createTask\n  listTasks\nhint: choose a listed operation or give the document that declares the intended operation"
        );
        let many: Vec<String> = (0..21).map(|i| format!("op{i:02}x")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let there = There {
            names: &many,
            ..there
        };
        assert_eq!(
            unknown("m", "zzzzzzzzzz", many.iter().copied(), &there),
            "m; it has 21 operations\nhint: ob show tasks.obi.json lists them"
        );
        let there = There {
            holder: "it",
            noun: ("example", "examples"),
            names: &[],
            list: None,
        };
        assert_eq!(unknown("m", "x", [], &there), "m; it has no examples");
    }
}
