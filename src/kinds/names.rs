//! Names in a binding's data that no schema has: a member that a map or a plain
//! expression takes from the operation's input or from the answer, or gives as output,
//! where the schema says which members there are. A name that is computed, a schema that
//! leaves room for other members, and whatever this does not read give no note. A note
//! is for an author and changes no result.
use super::declared::{listed, shown};
use openbindings::{Binding, JsonRef};
use std::{cell::Cell, collections::BTreeSet, iter::Peekable, str::Chars};

/// How many schemas one question may read. A reference can lead back to itself.
const WORK: usize = 500;
/// How deep a plain expression can be nested.
const DEPTH: usize = 32;

/// Picks the one of several names that another one is close to.
pub type Meant<'a> = &'a dyn for<'n> Fn(&str, &[&'n str]) -> Option<&'n str>;

/// A schema, and the document that its references are read in.
pub(super) struct Schema<'a> {
    pub document: JsonRef<'a>,
    pub value: JsonRef<'a>,
    /// What stands beside a `$ref` counts for nothing, as before OpenAPI 3.1.
    pub only_reference: bool,
}
impl<'a> Schema<'a> {
    /// Whether no value that satisfies this has a member `name` to read. Only a schema
    /// that says so counts: it is for an object, and allows no other members.
    fn lacks(&self, name: &str) -> bool {
        let closed = |value: JsonRef<'_>| {
            let properties = value.get("properties");
            let own = properties.and_then(|properties| properties.get(name));
            value.get("additionalProperties").and_then(JsonRef::as_bool) == Some(false)
                && value.get("patternProperties").is_none()
                && own.is_none_or(|own| own.as_bool() == Some(false))
        };
        // An expression reads the members of an array's items too.
        let no_array = |value: JsonRef<'_>| {
            value.get("type").is_some_and(|of| match of.elements() {
                Some(mut all) => all.all(|it| it.as_str().is_some_and(|it| it != "array")),
                None => of.as_str().is_some_and(|it| it != "array"),
            })
        };
        let work = || Cell::new(WORK);
        self.says(self.value, &work(), &closed) && self.says(self.value, &work(), &no_array)
    }

    /// Whether `value` or something that holds with it passes the test. Of alternatives,
    /// each must.
    fn says(
        &self,
        value: JsonRef<'a>,
        work: &Cell<usize>,
        test: &dyn Fn(JsonRef<'a>) -> bool,
    ) -> bool {
        let Some(left) = work.get().checked_sub(1) else {
            return false;
        };
        work.set(left);
        let reference = value.get("$ref");
        let alone = self.only_reference && reference.is_some();
        if !alone && test(value) {
            return true;
        }
        // With a base of its own, a reference in it leads elsewhere.
        if value.get("$id").is_some() {
            return false;
        }
        let target = reference.and_then(|it| local(self.document, it));
        if target.is_some_and(|target| self.says(target, work, test)) {
            return true;
        }
        let parts = |key| {
            value
                .get(key)
                .and_then(JsonRef::elements)
                .into_iter()
                .flatten()
        };
        !alone
            && (parts("allOf").any(|part| self.says(part, work, test))
                || ["anyOf", "oneOf"].into_iter().any(|key| {
                    parts(key).next().is_some()
                        && parts(key).all(|part| self.says(part, work, test))
                }))
    }

    /// The members that it names, to suggest one of them.
    fn members(&self) -> BTreeSet<String> {
        let names = Cell::new(BTreeSet::new());
        let read = |value: JsonRef<'_>| {
            let mut found = names.take();
            let own = value.get("properties").and_then(JsonRef::members);
            let own = own.into_iter().flatten();
            found.extend(own.filter_map(|it| Some(it.name.as_str()?.into_owned())));
            names.set(found);
            false
        };
        self.says(self.value, &Cell::new(WORK), &read);
        names.into_inner()
    }
}
/// What a reference within `document` leads to.
pub(super) fn local<'a>(document: JsonRef<'a>, reference: JsonRef<'_>) -> Option<JsonRef<'a>> {
    let reference = reference.as_str()?;
    let pointer = reference.strip_prefix('#')?;
    let plain = pointer.starts_with('/') && !pointer.contains('%');
    plain.then(|| document.at(pointer)).flatten()
}

/// The notes on the binding, each with the member of its data that it is about. `takes`
/// are the input members that its map uses, and `answers` the schemas of everything that
/// its output can be made of, or none if that is not known. `meant` picks the name that
/// one which does not exist is close to.
pub(super) fn notes(
    binding: &Binding,
    takes: BTreeSet<String>,
    answers: &[Schema<'_>],
    meant: Meant<'_>,
) -> Vec<(&'static str, String)> {
    let mut notes = Vec::new();
    let document = binding.document();
    let data = binding.value().get("data");
    let Some(data) = data.filter(|_| !document.uses_native_references()) else {
        return notes;
    };
    let operation = binding.operation();
    let schema = |of| {
        operation.value().get(of).map(|value| Schema {
            document: document.value(),
            value,
            only_reference: false,
        })
    };
    let plain = |of| Plain::read(&data.get(of)?.as_str()?);
    let mut note = |at, names: BTreeSet<String>, schemas: &[Schema<'_>], says: &str, has: &str| {
        let lacks = |name: &String| schemas.iter().all(|schema| schema.lacks(name));
        let unknown: BTreeSet<_> = names.into_iter().filter(lacks).collect();
        if schemas.is_empty() || unknown.is_empty() {
            return;
        }
        let known: BTreeSet<_> = schemas.iter().flat_map(Schema::members).collect();
        let known: Vec<_> = known.iter().map(String::as_str).collect();
        let said = listed(&unknown, |name| match meant(name, &known) {
            Some(meant) => format!("{} (did you mean {}?)", shown(name), shown(meant)),
            None => shown(name),
        });
        let members = if unknown.len() == 1 {
            "member"
        } else {
            "members"
        };
        notes.push((at, format!("{says} {members} {said}, and {has}")));
    };

    let input = plain("input").map_or(takes, |plain| plain.takes);
    let has = "the operation's input schema allows no such member";
    note(
        "input",
        input,
        schema("input").as_slice(),
        "this binding uses input",
        has,
    );

    let (takes, gives) = match plain("output") {
        Some(plain) => (plain.takes, plain.gives),
        None => (
            BTreeSet::new(),
            data.get("output").map_or_else(BTreeSet::new, mapped),
        ),
    };
    let has = "the description of the answer allows no such member";
    note(
        "output",
        takes,
        answers,
        "the output of this binding reads",
        has,
    );
    let has = "the operation's output schema allows no such member";
    note(
        "output",
        gives,
        schema("output").as_slice(),
        "this binding gives output",
        has,
    );
    notes
}
/// The members that a map of an answer's parts gives.
fn mapped(output: JsonRef<'_>) -> BTreeSet<String> {
    let body = output.get("body").and_then(JsonRef::as_str);
    let body = body.filter(|name| name != "*");
    let header = output.get("header").and_then(JsonRef::members);
    let header = header.into_iter().flatten();
    let names = body
        .into_iter()
        .chain(header.filter_map(|it| it.value.as_str()));
    names.map(|name| name.into_owned()).collect()
}

/// An expression that only picks members, and may put them into objects and lists. The
/// evaluator gives no syntax tree, so anything else counts as computed and is not read.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plain {
    /// The members of the value that it works on.
    takes: BTreeSet<String>,
    /// The members of its result, if that is an object.
    gives: BTreeSet<String>,
}
impl Plain {
    fn read(text: &str) -> Option<Self> {
        let mut plain = Self::default();
        let mut rest = text.chars().peekable();
        plain.value(&mut rest, 0)?;
        next(&mut rest).is_none().then_some(plain)
    }

    fn value(&mut self, rest: &mut Peekable<Chars<'_>>, depth: usize) -> Option<()> {
        if depth > DEPTH {
            return None;
        }
        match next(rest)? {
            '{' => self.list(rest, '}', depth, |plain, rest| {
                let quote = next(rest).filter(|it| matches!(it, '"' | '\''))?;
                rest.next();
                let name = until(rest, quote)?;
                if depth == 0 {
                    plain.gives.insert(name);
                }
                (next(rest)? == ':').then(|| rest.next()).map(drop)
            }),
            '[' => self.list(rest, ']', depth, |_, _| Some(())),
            quote @ ('"' | '\'') => {
                rest.next();
                until(rest, quote).map(drop)
            }
            '0'..='9' => {
                while rest.next_if(char::is_ascii_digit).is_some() {}
                Some(())
            }
            '$' => {
                rest.next();
                rest.next_if_eq(&'$');
                match rest.next_if_eq(&'.') {
                    Some(_) => self.path(rest),
                    // A function or a variable has a name.
                    None => rest.peek().is_none_or(|it| !in_name(*it)).then_some(()),
                }
            }
            _ => self.path(rest),
        }
    }

    /// What stands between brackets, each after what `before` reads.
    fn list(
        &mut self,
        rest: &mut Peekable<Chars<'_>>,
        end: char,
        depth: usize,
        before: impl Fn(&mut Self, &mut Peekable<Chars<'_>>) -> Option<()>,
    ) -> Option<()> {
        rest.next();
        if next(rest)? == end {
            rest.next();
            return Some(());
        }
        loop {
            before(self, rest)?;
            self.value(rest, depth + 1)?;
            next(rest)?;
            match rest.next()? {
                ',' => {}
                it => return (it == end).then_some(()),
            }
        }
    }

    /// Names with dots between them. Only the first is a member of the value itself.
    fn path(&mut self, rest: &mut Peekable<Chars<'_>>) -> Option<()> {
        let mut first = true;
        loop {
            let name = if rest.next_if_eq(&'`').is_some() {
                until(rest, '`')?
            } else {
                let mut name = String::new();
                while let Some(it) = rest.next_if(|it| in_name(*it)) {
                    name.push(it);
                }
                match &*name {
                    "" | "and" | "or" | "in" | "function" => return None,
                    "true" | "false" | "null" if first => return Some(()),
                    _ if name.starts_with(|it: char| it.is_ascii_digit()) => return None,
                    _ => name,
                }
            };
            if first {
                self.takes.insert(name);
            }
            first = false;
            if rest.next_if_eq(&'.').is_none() {
                return Some(());
            }
        }
    }
}
fn in_name(it: char) -> bool {
    it.is_ascii_alphanumeric() || it == '_'
}
/// The next character that is no white space, which stays.
fn next(rest: &mut Peekable<Chars<'_>>) -> Option<char> {
    while rest.next_if(|it| it.is_ascii_whitespace()).is_some() {}
    rest.peek().copied()
}
/// The text up to `end`, which is taken too. One with an escape is not read.
fn until(rest: &mut Peekable<Chars<'_>>, end: char) -> Option<String> {
    let mut text = String::new();
    loop {
        match rest.next()? {
            it if it == end => return Some(text),
            '\\' => return None,
            it => text.push(it),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;

    fn read(text: &str) -> Option<(Vec<String>, Vec<String>)> {
        let plain = Plain::read(text)?;
        let list = |names: BTreeSet<String>| names.into_iter().collect();
        Some((list(plain.takes), list(plain.gives)))
    }

    fn own(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    /// Only what surely picks members is read.
    #[test]
    fn an_expression_that_computes_is_not_read() {
        for (text, takes, gives) in [
            ("receipt", &["receipt"][..], &[][..]),
            (" $.order.id ", &["order"], &[]),
            ("$$.`the id`", &["the id"], &[]),
            ("$", &[], &[]),
            ("{}", &[], &[]),
            (
                r#"{"args": {'word': title, "n": [1, tags, true]}, "stdin": $}"#,
                &["tags", "title"],
                &["args", "stdin"],
            ),
        ] {
            let (took, gave) = read(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((took, gave), (own(takes), own(gives)), "{text}");
        }
        for text in [
            "",
            "()",
            "$trim($)",
            "$name",
            "items[0]",
            "a & b",
            "a - b",
            "a ? b",
            "a.$string()",
            "$keys(operations)",
            "{name: 1}",
            r#"{"a\n": b}"#,
            "a /* b */",
            "*",
            "a.*",
            "%.a",
            "a.b^(c)",
            "a := b",
            "1.5",
            "größe",
            "{\"a\": b",
            &"[".repeat(1000),
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    /// A schema that leaves room for the name, or that is not read, lacks nothing.
    #[test]
    fn only_a_closed_schema_lacks_a_name() {
        let closed =
            r#""type":"object","properties":{"a":{},"no":false},"additionalProperties":false"#;
        let lacks = |schema: &str, only_reference| {
            let text = format!(
                r##"{{"schemas":{{"C":{{{closed}}},"round":{{"$ref":"#/schemas/round"}}}},"it":{schema}}}"##
            );
            let document = JsonValue::parse(text).unwrap();
            let document = document.view();
            let value = document.get("it").unwrap();
            let schema = Schema {
                document,
                value,
                only_reference,
            };
            assert!(!schema.lacks("a"));
            schema.lacks("b")
        };
        let own = format!("{{{closed}}}");
        for schema in [
            &*own,
            r##"{"$ref":"#/schemas/C"}"##,
            r##"{"allOf":[{},{"$ref":"#/schemas/C"}]}"##,
            r##"{"anyOf":[{"$ref":"#/schemas/C"},{"$ref":"#/schemas/C"}]}"##,
            r#"{"type":["object","null"],"properties":{"a":true},"additionalProperties":false}"#,
        ] {
            assert!(lacks(schema, false), "{schema}");
        }
        for schema in [
            "{}",
            "true",
            r#"{"type":"object","properties":{"a":{}}}"#,
            r#"{"type":"object","properties":{"a":{}},"additionalProperties":{}}"#,
            r#"{"properties":{"a":{}},"additionalProperties":false}"#,
            r#"{"type":["object","array"],"properties":{"a":{}},"additionalProperties":false}"#,
            r#"{"type":"object","properties":{"a":{}},"patternProperties":{"^b":{}},"additionalProperties":false}"#,
            r##"{"oneOf":[{"$ref":"#/schemas/C"},{}]}"##,
            r##"{"$ref":"#/schemas/round"}"##,
            r##"{"$ref":"other.json#/schemas/C"}"##,
            r##"{"$id":"https://example.com/","$ref":"#/schemas/C"}"##,
        ] {
            assert!(!lacks(schema, false), "{schema}");
        }
        let beside = r##"{"$ref":"#/none","type":"object","properties":{"a":{}},"additionalProperties":false}"##;
        assert!(lacks(beside, false) && !lacks(beside, true));
    }
}
