//! A name typed for something a document or a report holds that identifies
//! nothing (spine, R4; STYLE S3 and S4's name-not-found row; 'ob help
//! documents', "Names"), in one form for every command: a did-you-mean when
//! one name is close; otherwise how many there are and each of them on a
//! detail line, or past a screenful the command that lists them.
use crate::text;

/// Up to this many names are listed when the name typed is close to none.
pub(crate) const LISTED: usize = 20;

/// The name among `candidates` to suggest for `name`: the closest within a
/// third of its length in edits, or one edit for a name shorter than three
/// characters, an adjacent transposition counting as one edit;
/// otherwise the only candidate that ends with `name` after a dot, as a
/// qualified key typed by its last segments (`get` for
/// `openbindings.document-store.get`, e2e4-dogfood F8).
pub(crate) fn closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let length = name.chars().count();
    let threshold = (length / 3).max(1);
    let mut best: Option<(usize, &str)> = None;
    // None while no candidate ends with the name; Some(None) once two do.
    let mut suffixed: Option<Option<&str>> = None;
    for candidate in candidates {
        // A distance is at least the difference in length.
        if candidate.chars().count().abs_diff(length) <= threshold {
            let d = distance(name, candidate);
            if d <= threshold && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, candidate));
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
    best.map(|(_, c)| c).or(suffixed.flatten())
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
        .filter_map(|member| member.name.as_str())
        .collect()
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

impl There<'_> {
    pub(crate) fn fallback(&self) -> Fallback {
        self.fallback_marked(|_| None)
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
            hint,
        }
    }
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
            "no operation named \"zz\" in tasks.obi.json; it has 2 operations\n  createTask\n  listTasks"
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
