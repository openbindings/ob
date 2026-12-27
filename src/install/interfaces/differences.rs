//! What is not the same in two values of a document, place by place. A person
//! decides by it, so each place is there, and a value too long to show whole is
//! shown where it differs.
use crate::{json::quoted, service::carry::same, text};
use openbindings::JsonRef;
use std::{borrow::Cow, collections::BTreeSet};

/// One place, and what is there before and now. Either is None where that
/// version has nothing there.
pub(crate) struct Difference<'a> {
    pub at: Vec<String>,
    was: Option<JsonRef<'a>>,
    is: Option<JsonRef<'a>>,
}

/// Every place where the two differ. An object or an array is as many places as
/// it has values, so that none of them can hide behind the others.
pub(crate) fn between<'a>(
    was: Option<JsonRef<'a>>,
    is: Option<JsonRef<'a>>,
) -> Vec<Difference<'a>> {
    let mut found = vec![];
    collect(&mut vec![], was, is, &mut found);
    found
}

fn collect<'a>(
    at: &mut Vec<String>,
    was: Option<JsonRef<'a>>,
    is: Option<JsonRef<'a>>,
    found: &mut Vec<Difference<'a>>,
) {
    if same(was, is) {
        return;
    }
    let (before, now) = (Shape::of(was), Shape::of(is));
    // Its parts say it all, unless one side has a value of another shape there.
    let by_parts = match (before, now) {
        (Shape::Object | Shape::Array, Shape::Object | Shape::Array) => before == now,
        (Shape::Nothing | Shape::Empty, Shape::Object | Shape::Array)
        | (Shape::Object | Shape::Array, Shape::Nothing | Shape::Empty) => true,
        _ => false,
    };
    if !by_parts {
        let at = at.clone();
        found.push(Difference { at, was, is });
    }
    let sides: &[_] = match before == now {
        true => &[(was, is)],
        false => &[(was, None), (None, is)],
    };
    for (was, is) in sides {
        let names = |of: &Option<JsonRef<'a>>| of.map_or_else(BTreeSet::new, names);
        for name in names(was).union(&names(is)) {
            let part = |of: &Option<JsonRef<'a>>| of.and_then(|of| part(of, name));
            at.push(shown_name(name));
            collect(at, part(was), part(is), found);
            at.pop();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Nothing,
    /// An object or an array with nothing in it.
    Empty,
    Value,
    Object,
    Array,
}
impl Shape {
    fn of(value: Option<JsonRef<'_>>) -> Self {
        let Some(value) = value else {
            return Self::Nothing;
        };
        let members = (value.members()).map(|mut members| members.next().is_some());
        let elements = (value.elements()).map(|mut elements| elements.next().is_some());
        match (members, elements) {
            (Some(true), _) => Self::Object,
            (_, Some(true)) => Self::Array,
            (None, None) => Self::Value,
            _ => Self::Empty,
        }
    }
}
/// The names of a value's parts, or their numbers.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Name {
    Member(String),
    Element(usize),
}
fn names(value: JsonRef<'_>) -> BTreeSet<Name> {
    let members = (value.members().into_iter().flatten())
        .filter_map(|member| Some(Name::Member(member.name.as_str()?.into_owned())));
    let elements = value.elements().into_iter().flatten().enumerate();
    members
        .chain(elements.map(|(at, _)| Name::Element(at)))
        .collect()
}
fn part<'a>(value: JsonRef<'a>, name: &Name) -> Option<JsonRef<'a>> {
    match name {
        Name::Member(name) => value.get(name),
        Name::Element(at) => value.elements()?.nth(*at),
    }
}
/// As it is where nothing in it can be taken for ob's own words, or else in
/// quotes.
fn shown_name(name: &Name) -> String {
    match name {
        Name::Element(at) => at.to_string(),
        Name::Member(name) => {
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            match !name.is_empty() && name.len() <= 60 && name.chars().all(plain) {
                true => name.clone(),
                false => text::excerpt(name),
            }
        }
    }
}

impl Difference<'_> {
    /// Both values, such as `"delete", and not "get"`, and whether a part of
    /// one is left out, which is so if it takes more than `most` characters.
    pub fn said(&self, most: usize) -> (String, bool) {
        let first = first_apart(self.was, self.is);
        let ((is, cut), (was, also)) = (value(self.is, first, most), value(self.was, first, most));
        (format!("{is}, and not {was}"), cut || also)
    }
    /// What is there now, and whether a part of it is left out.
    pub fn now(&self, most: usize) -> (String, bool) {
        value(self.is, 0, most)
    }
    /// Whether the place is this one or within it.
    pub fn is_in(&self, place: &[&str]) -> bool {
        self.at.len() >= place.len() && self.at.iter().zip(place).all(|(at, name)| at == name)
    }
    /// The place, such as `input.query.limit`.
    pub fn place(&self, of: usize) -> String {
        text::cut(&self.at[of..].join("."))
    }
}

/// The most of a value that is shown at once in a review of many, and what is
/// shown of one that is cut.
pub(crate) const MOST: usize = 120;

fn characters(value: JsonRef<'_>) -> Cow<'_, str> {
    value.as_str().unwrap_or_else(|| value.text())
}
/// How many characters are the same at the start of two texts.
fn first_apart(was: Option<JsonRef<'_>>, is: Option<JsonRef<'_>>) -> usize {
    let (Some(was), Some(is)) = (was, is) else {
        return 0;
    };
    if Shape::of(Some(was)) != Shape::Value || Shape::of(Some(is)) != Shape::Value {
        return 0;
    }
    let (was, is) = (characters(was), characters(is));
    was.chars()
        .zip(is.chars())
        .take_while(|(a, b)| a == b)
        .count()
}
/// A value in words. One of more than `most` characters is shown from a little before `apart`, the
/// first character that the other does not have.
fn value(of: Option<JsonRef<'_>>, apart: usize, most: usize) -> (String, bool) {
    let Some(value) = of else {
        return ("nothing".into(), false);
    };
    match Shape::of(Some(value)) {
        Shape::Object => return ("an object".into(), false),
        Shape::Array => return ("a list".into(), false),
        _ => {}
    }
    let whole = characters(value);
    let length = |text: &str| quoted(text).chars().count() - 2;
    if length(&whole) <= most {
        let shown = match value.as_str() {
            Some(text) => quoted(&text),
            None => text::visible(&whole).into_owned(),
        };
        return (shown, false);
    }
    // What comes before is there to find the place by, and takes no more than
    // a part of the room, however it is written.
    let mut start = 0;
    if length(&whole.chars().take(apart).collect::<String>()) > MOST / 2 {
        let before: Vec<_> = whole.chars().take(apart).collect();
        let mut room = MOST / 4;
        start = apart;
        while start > 0 {
            let taken = length(before[start - 1].encode_utf8(&mut [0; 4]));
            if taken > room {
                break;
            }
            (start, room) = (start - 1, room - taken);
        }
    }
    let rest: String = whole.chars().skip(start).collect();
    let shown = text::excerpt(&rest);
    match start {
        0 => (shown, true),
        _ => {
            let from = text::grouped(start + 1);
            (format!("{shown} from its character {from} on"), true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;
    use serde_json::{Value, json};

    fn all(was: &Value, is: &Value) -> Vec<String> {
        let [was, is] = [was, is].map(|it| JsonValue::from_serializable(it).unwrap());
        let found = between(Some(was.view()), Some(is.view()));
        (found.iter())
            .map(|one| format!("{} {}", one.place(0), one.said(MOST).0))
            .collect()
    }

    #[test]
    fn each_place_is_told() {
        let was = json!({"method": "get", "input": {"query": {"page": "$.page", "all": 1}},
            "list": [1, 2], "gone": {"a": true}, "same": [{"x": 1}], "one": "x", "empty": {}});
        let is = json!({"method": "delete", "input": {"query": {"page": "$.page", "all": 2}},
            "list": [1, 3, null], "new": {"b": {"c": "d"}}, "same": [{"x": 1.0}],
            "one": {"y": "z"}, "empty": []});
        assert_eq!(
            all(&was, &is),
            [
                "empty [], and not {}",
                "gone.a nothing, and not true",
                "input.query.all 2, and not 1",
                "list.1 3, and not 2",
                "list.2 null, and not nothing",
                "method \"delete\", and not \"get\"",
                "new.b.c \"d\", and not nothing",
                "one an object, and not \"x\"",
                "one.y \"z\", and not nothing",
            ]
        );
        // The author's names cannot read as ob's words.
        let odd = json!({"a. Nothing differs": 1, "b\n": 2, "": 3});
        assert_eq!(
            all(&json!({}), &odd),
            [
                "\"\" 3, and not nothing",
                "\"a. Nothing differs\" 1, and not nothing",
                "\"b\\n\" 2, and not nothing",
            ]
        );
    }

    /// What differs is in what is shown, wherever it is and however what comes
    /// before it is written.
    #[test]
    fn a_long_value_is_shown_where_it_differs() {
        for before in [
            "x".repeat(3_000),
            "\u{202e}".repeat(100),
            "\u{1f600}".repeat(119),
        ] {
            let of = |end: &str| json!({"v": format!("{before}{end}{}", "y".repeat(500))});
            let said = all(&of("ONE"), &of("TWO")).concat();
            assert!(said.contains("TWO") && said.contains("ONE"), "{said}");
            assert!(said.chars().count() < 500, "{said}");
        }
        let said = all(
            &json!({"v": "a".repeat(200)}),
            &json!({"v": "a".repeat(201)}),
        )
        .concat();
        assert!(said.contains("from its character 171 on"), "{said}");
        let long = format!("{}1", "9".repeat(300));
        let [was, is] = [&*long, "7"].map(|it| JsonValue::parse(it).unwrap());
        let found = between(Some(was.view()), Some(is.view()));
        assert_eq!(found[0].now(MOST), ("7".into(), false));
        assert!(found[0].said(MOST).1);
    }
}
