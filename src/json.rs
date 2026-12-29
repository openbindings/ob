//! The JSON report writer (spine, section 5). A report is built as a value and
//! written in one layout: two spaces per level, one member per line, except
//! that an array of scalars, and an object the report marks as a `Line` (a
//! location, an error), is written on one line.
use crate::output::{Warnings, display, stdout};
use openbindings::Pointer;
pub(crate) use openbindings_cli::text::quoted;
use std::io::{self, Write};

#[derive(Clone)]
pub(crate) enum Json {
    Bool(bool),
    /// An admitted exact JSON value, including author-supplied numeric tokens.
    Exact(openbindings::JsonValue),
    /// An exact value whose lines are indented with the report, such as a
    /// fetched schema in a patch.
    Indented(openbindings::JsonValue),
    /// An exact value laid out as the report lays out its own members, every
    /// token kept as spelled, such as a role's report or a stored context
    /// value written on one line.
    Laid(openbindings::JsonValue),
    Number(usize),
    String(String),
    Pointer(Pointer),
    Array(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
    /// An object written on one line.
    Line(Vec<(&'static str, Json)>),
    /// An object laid out as `Object` is, whose member names are known only
    /// at run time, such as a stored context object's or a patch operation's
    /// copied from a document. Each name is its exact JSON string token,
    /// quotes included, written as spelled.
    Members(Vec<(String, Json)>),
}

impl From<&crate::kinds::BindingRemedy> for Json {
    fn from(remedy: &crate::kinds::BindingRemedy) -> Self {
        Self::Line(vec![
            ("kind", Self::string(remedy.kind)),
            ("target", Self::string(&remedy.target)),
        ])
    }
}

impl Json {
    pub(crate) fn string(text: impl Into<String>) -> Self {
        Self::String(text.into())
    }

    pub(crate) fn compact(&self) -> String {
        let mut json = String::new();
        self.render(&mut json, 0);
        crate::text::compact(&json)
    }

    fn scalar(&self) -> bool {
        matches!(
            self,
            Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Pointer(_)
        )
    }

    fn render(&self, text: &mut String, depth: usize) {
        match self {
            Self::Exact(value) => text.push_str(&value.text()),
            Self::Indented(value) => indented(text, &value.text(), depth),
            Self::Laid(value) => laid(text, value.view(), depth),
            Self::Bool(value) => text.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => text.push_str(&value.to_string()),
            Self::String(value) => text.push_str(&quoted(value)),
            Self::Pointer(pointer) => match pointer.as_str() {
                Some(value) => text.push_str(&quoted(value)),
                None => text.push_str(&crate::text::visible(&pointer.to_exact_json())),
            },
            Self::Array(items) if items.iter().all(Self::scalar) => {
                text.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        text.push_str(", ");
                    }
                    item.render(text, depth);
                }
                text.push(']');
            }
            Self::Array(items) => {
                block(text, depth, '[', ']', items.iter().map(|item| (None, item)));
            }
            Self::Object(members) => {
                block(
                    text,
                    depth,
                    '{',
                    '}',
                    members.iter().map(|(name, value)| (Some(*name), value)),
                );
            }
            Self::Line(members) if members.is_empty() => text.push_str("{}"),
            Self::Line(members) => {
                text.push_str("{ ");
                for (index, (name, value)) in members.iter().enumerate() {
                    if index > 0 {
                        text.push_str(", ");
                    }
                    text.push_str(&quoted(name));
                    text.push_str(": ");
                    value.render(text, depth);
                }
                text.push_str(" }");
            }
            Self::Members(members) => members_block(text, depth, members),
        }
    }
}

/// `block` for an object whose names are exact tokens.
fn members_block(text: &mut String, depth: usize, members: &[(String, Json)]) {
    if members.is_empty() {
        text.push_str("{}");
        return;
    }
    text.push('{');
    for (index, (name, value)) in members.iter().enumerate() {
        text.push('\n');
        indent(text, depth + 1);
        text.push_str(name);
        text.push_str(": ");
        value.render(text, depth + 1);
        if index + 1 < members.len() {
            text.push(',');
        }
    }
    text.push('\n');
    indent(text, depth);
    text.push('}');
}

fn block<'a>(
    text: &mut String,
    depth: usize,
    open: char,
    close: char,
    entries: impl ExactSizeIterator<Item = (Option<&'a str>, &'a Json)>,
) {
    if entries.len() == 0 {
        text.push(open);
        text.push(close);
        return;
    }
    text.push(open);
    let count = entries.len();
    for (index, (name, value)) in entries.enumerate() {
        text.push('\n');
        indent(text, depth + 1);
        if let Some(name) = name {
            text.push_str(&quoted(name));
            text.push_str(": ");
        }
        value.render(text, depth + 1);
        if index + 1 < count {
            text.push(',');
        }
    }
    text.push('\n');
    indent(text, depth);
    text.push(close);
}

/// Every token stays exact. A value on several lines has its own common
/// indentation replaced by the report's, and its line ends by the report's.
/// A JSON string never holds a raw line break, so only whitespace between
/// tokens changes.
fn indented(text: &mut String, value: &str, depth: usize) {
    let mut lines = value
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    text.push_str(lines.next().unwrap_or_default());
    let rest: Vec<_> = lines.collect();
    let blank = |line: &&str| line.trim_start_matches([' ', '\t']).is_empty();
    let mut common: Option<&str> = None;
    for line in rest.iter().filter(|line| !blank(line)) {
        let own = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        common = Some(common.map_or(own, |prefix| {
            let shared = prefix
                .bytes()
                .zip(own.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            &prefix[..shared]
        }));
    }
    for line in rest {
        text.push('\n');
        if !blank(&line) {
            indent(text, depth);
            text.push_str(&line[common.map_or(0, str::len)..]);
        }
    }
}

/// The report's layout for an exact value: one member or element of an
/// object or array to a line, an array of scalars on one line, every token
/// (member names included) as spelled. Walks with an explicit stack, so a
/// deep value never deepens the call stack.
fn laid(text: &mut String, value: openbindings::JsonRef<'_>, depth: usize) {
    enum Step<'a> {
        Value(openbindings::JsonRef<'a>, usize),
        Text(String),
    }
    let scalar = |v: &openbindings::JsonRef<'_>| v.members().is_none() && v.elements().is_none();
    let line = |depth: usize, rest: &str| {
        let mut s = String::from("\n");
        indent(&mut s, depth);
        s.push_str(rest);
        s
    };
    let mut stack = vec![Step::Value(value, depth)];
    while let Some(step) = stack.pop() {
        let (value, depth) = match step {
            Step::Text(s) => {
                text.push_str(&s);
                continue;
            }
            Step::Value(value, depth) => (value, depth),
        };
        let mut steps = Vec::new();
        if let Some(members) = value.members() {
            let members: Vec<_> = members.collect();
            if members.is_empty() {
                text.push_str("{}");
                continue;
            }
            text.push('{');
            let last = members.len() - 1;
            for (i, m) in members.into_iter().enumerate() {
                steps.push(Step::Text(line(depth + 1, &format!("{}: ", m.name.text()))));
                steps.push(Step::Value(m.value, depth + 1));
                if i < last {
                    steps.push(Step::Text(",".into()));
                }
            }
            steps.push(Step::Text(line(depth, "}")));
        } else if let Some(items) = value.elements() {
            let items: Vec<_> = items.collect();
            if items.iter().all(scalar) {
                let words: Vec<_> = items.iter().map(|v| v.text()).collect();
                text.push('[');
                text.push_str(&words.join(", "));
                text.push(']');
                continue;
            }
            text.push('[');
            let last = items.len() - 1;
            for (i, item) in items.into_iter().enumerate() {
                steps.push(Step::Text(line(depth + 1, "")));
                steps.push(Step::Value(item, depth + 1));
                if i < last {
                    steps.push(Step::Text(",".into()));
                }
            }
            steps.push(Step::Text(line(depth, "]")));
        } else {
            text.push_str(&value.text());
            continue;
        }
        stack.extend(steps.into_iter().rev());
    }
}

fn indent(text: &mut String, depth: usize) {
    for _ in 0..depth {
        text.push_str("  ");
    }
}

const FORMAT_ONE: &str = "{\n  \"formatVersion\": 1";
/// A report of `--native` has no format version, since its fields are
/// experimental. It names the specification that ob applied, as format 1 does,
/// and not what the documents declare.
fn native_header() -> &'static str {
    static HEADER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HEADER.get_or_init(|| {
        let applied = crate::validate::specification(
            openbindings::APPLIED_SPEC_RELEASE,
            openbindings::APPLIED_SPEC_REVISION,
        );
        format!("{{\n  \"specification\": {}", member_text(&applied, 1))
    })
}

/// One report on stdout, keeping only the current document entry.
#[derive(Default)]
pub(crate) struct Documents {
    native: bool,
    started: bool,
    disconnected: bool,
}

impl Documents {
    pub(crate) fn new(native: bool) -> Self {
        Self {
            native,
            ..Self::default()
        }
    }

    fn header(&self) -> &'static str {
        if self.native {
            native_header()
        } else {
            FORMAT_ONE
        }
    }

    pub(crate) fn entry(&mut self, entry: Json, warnings: &Warnings) -> io::Result<()> {
        if self.disconnected {
            return Ok(());
        }
        let mut text = if self.started {
            ",\n    ".to_owned()
        } else {
            format!("{},\n  \"documents\": [\n    ", self.header())
        };
        entry.render(&mut text, 2);
        self.started = true;
        let mut out = warnings.run().stdout();
        match display(&mut out, text, warnings).and_then(|()| out.flush()) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                // Keep processing later documents as before, even if stdout closed early.
                self.disconnected = true;
                Ok(())
            }
            result => result,
        }
    }

    /// Whether the report's reader went away.
    pub(crate) fn gone(&self) -> bool {
        self.disconnected
    }

    /// Close the report, unless its reader went away, which ends it
    /// quietly: the run's exit status stays its answer.
    pub(crate) fn finish(self, warnings: &Warnings) -> io::Result<()> {
        if self.disconnected {
            return Ok(());
        }
        let mut end = if self.started {
            "\n  ]".to_owned()
        } else {
            format!("{},\n  \"documents\": []", self.header())
        };
        end.push_str(&closing(warnings));
        crate::output::unless_gone(warnings.run().stdout().write_all(end.as_bytes()))
    }
}

/// The members of a report between the first, its format version, and the
/// last, the run's warnings, which [`report`] adds (section 5).
pub(crate) type Members = Vec<(&'static str, Json)>;

/// Common R5 edit report fields, in the order specified in the draft.
pub(crate) fn edit_report(
    document: &str,
    changed: bool,
    applied: bool,
    patch: Json,
    extra: impl IntoIterator<Item = (&'static str, Json)>,
) -> Members {
    let mut fields = vec![
        ("document", Json::string(document)),
        (
            "change",
            Json::string(if changed { "changed" } else { "no-change" }),
        ),
        ("applied", Json::Bool(applied)),
        ("patch", patch),
    ];
    fields.extend(extra);
    fields
}

/// A value as a member of a report writes it at `depth`, for a report
/// written partly by hand: its lines indented to that depth, the first
/// following the member's name.
pub(crate) fn member_text(value: &Json, depth: usize) -> String {
    let mut text = String::new();
    value.render(&mut text, depth);
    text
}

/// What ends a report written as it goes, after its last member: the run's
/// warnings (section 5).
pub(crate) fn closing(warnings: &Warnings) -> String {
    let warnings = member_text(&warnings.report(), 1);
    format!(",\n  \"warnings\": {warnings}\n}}\n")
}

/// Write a report of `members`: they follow its format version, and the
/// run's warnings follow them (section 5), which say what [display] escaped
/// in them.
pub(crate) fn report(
    out: &mut impl Write,
    members: Members,
    warnings: &Warnings,
) -> io::Result<()> {
    write_report(out, FORMAT_ONE, members, warnings)
}

/// The fields of --native do not belong to the closed format-1 report schemas.
pub(crate) fn native_report(members: Members, warnings: &Warnings) -> io::Result<()> {
    write_report(&mut stdout(), native_header(), members, warnings)
}

fn write_report(
    out: &mut impl Write,
    header: &str,
    members: Members,
    warnings: &Warnings,
) -> io::Result<()> {
    let mut text = header.to_owned();
    for (name, value) in &members {
        text.push_str(",\n  ");
        text.push_str(&quoted(name));
        text.push_str(": ");
        value.render(&mut text, 1);
    }
    display(out, text, warnings)?;
    out.write_all(closing(warnings).as_bytes())
}

/// Write a value followed by a newline.
#[cfg(test)]
pub(crate) fn write(out: &mut impl Write, report: &Json) -> io::Result<()> {
    let mut text = String::new();
    report.render(&mut text, 0);
    text.push('\n');
    out.write_all(text.as_bytes())
}

/// Stream the entry array of a list report. Render one entry at a time:
/// many bindings can refer to a single source with a long kind string.
pub(crate) fn write_context_list(
    out: &mut impl Write,
    profile: &str,
    entries: impl Iterator<Item = Json>,
    warnings: &Warnings,
) -> io::Result<()> {
    write!(
        out,
        "{{\n  \"formatVersion\": 1,\n  \"profile\": {},\n  \"contexts\": [",
        quoted(profile)
    )?;
    let mut first = true;
    let mut buffer = String::new();
    for entry in entries {
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        out.write_all(b"\n    ")?;
        buffer.clear();
        entry.render(&mut buffer, 2);
        display(out, &buffer, warnings)?;
    }
    if !first {
        out.write_all(b"\n  ")?;
    }
    out.write_all(b"]")?;
    out.write_all(closing(warnings).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_the_draft() {
        let report = Json::Object(vec![
            ("formatVersion", Json::Number(1)),
            (
                "documents",
                Json::Array(vec![Json::Object(vec![
                    (
                        "specification",
                        Json::Line(vec![
                            ("release", Json::string("0.2.0")),
                            ("revision", Json::string("c1419c9")),
                        ]),
                    ),
                    (
                        "tags",
                        Json::Array(vec![Json::string("a"), Json::Bool(true)]),
                    ),
                    ("findings", Json::Array(vec![])),
                    ("rules", Json::Object(vec![])),
                ])]),
            ),
        ]);
        let mut out = Vec::new();
        write(&mut out, &report).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"formatVersion\": 1,\n  \"documents\": [\n    {\n      \"specification\": { \"release\": \"0.2.0\", \"revision\": \"c1419c9\" },\n      \"tags\": [\"a\", true],\n      \"findings\": [],\n      \"rules\": {}\n    }\n  ]\n}\n"
        );
    }

    #[test]
    fn an_exact_value_on_several_lines_is_indented_with_the_report() {
        let value = |text: &str| Json::Indented(openbindings::JsonValue::parse(text).unwrap());
        let report = Json::Object(vec![
            (
                "patch",
                Json::Array(vec![Json::Object(vec![(
                    "value",
                    value("{\r\n\t\t\"a\": [1.50,\r\n\t\t  \"\\u0062\"]\r\n\r\n\t}"),
                )])]),
            ),
            ("one", value("{ \"b\":  2 }")),
        ]);
        let mut out = Vec::new();
        write(&mut out, &report).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"patch\": [\n    {\n      \"value\": {\n      \t\"a\": [1.50,\n      \t  \"\\u0062\"]\n\n      }\n    }\n  ],\n  \"one\": { \"b\":  2 }\n}\n"
        );
    }

    #[test]
    fn a_compact_value_is_laid_out_like_the_report_with_its_tokens() {
        let value = openbindings::JsonValue::parse(
            r#"{"a":[],"\u0062":[1.50,"x"],"c":[{"d":{}},[2]],"e":{"f":null}}"#,
        )
        .unwrap();
        let report = Json::Object(vec![("report", Json::Laid(value))]);
        let mut out = Vec::new();
        write(&mut out, &report).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"report\": {\n    \"a\": [],\n    \"\\u0062\": [1.50, \"x\"],\n    \"c\": [\n      {\n        \"d\": {}\n      },\n      [2]\n    ],\n    \"e\": {\n      \"f\": null\n    }\n  }\n}\n"
        );
    }

    #[test]
    fn members_named_at_run_time_keep_their_tokens() {
        let report = Json::Object(vec![(
            "context",
            Json::Members(vec![
                (
                    r#""secr\u0065t""#.to_owned(),
                    Json::Line(vec![("masked", Json::Bool(true))]),
                ),
                ("\"empty\"".to_owned(), Json::Members(vec![])),
            ]),
        )]);
        let mut out = Vec::new();
        write(&mut out, &report).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"context\": {\n    \"secr\\u0065t\": { \"masked\": true },\n    \"empty\": {}\n  }\n}\n"
        );
    }

    #[test]
    fn strings_escape_quotes_and_control_characters() {
        assert_eq!(quoted("a\"b\\c\n\u{1b}é"), r#""a\"b\\c\n\u001bé""#);
    }
}
