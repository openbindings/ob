use super::{profile::*, *};
use crate::json::Json;
use openbindings::Dependency;

struct BindingRow {
    key: String,
    source: String,
    kind: String,
    meets: bool,
}
impl BindingRow {
    fn json(&self) -> Json {
        Json::Object(vec![
            ("key", Json::string(&self.key)),
            ("source", Json::string(&self.source)),
            ("kind", Json::string(&self.kind)),
            ("meetsKinds", Json::Bool(self.meets)),
        ])
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Answer {
    Cannot,
    Undecided,
    Serves,
}
impl Answer {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cannot => "cannot-serve",
            Self::Undecided => "no-verdict",
            Self::Serves => "serves",
        }
    }
    fn status(self) -> Status {
        match self {
            Self::Cannot => Status::No,
            Self::Undecided => Status::NoVerdict,
            Self::Serves => Status::Done,
        }
    }
}
/// A command that would resolve an entry: its arguments, and which of them
/// are placeholders for the user to fill in.
struct Remedy {
    argv: Vec<String>,
    placeholders: Vec<usize>,
}
impl Remedy {
    fn command(&self) -> String {
        report::command(&self.argv, &self.placeholders)
    }
}
struct Entry {
    row: Row,
    remedies: Vec<Remedy>,
    bindings: Vec<BindingRow>,
    serving: Option<Answer>,
}
impl Entry {
    fn new(row: Row, doc: &Side, dep: Option<&Dependency>, args: &ArgMatches) -> Self {
        let mut result = Self {
            row,
            remedies: vec![],
            bindings: vec![],
            serving: None,
        };
        if let Some(d) = dep {
            if let Some(op) = result
                .row
                .provided
                .as_deref()
                .and_then(|key| doc.doc.operation(key))
            {
                result.bindings = op
                    .bindings()
                    .into_iter()
                    .map(|binding| {
                        let source = binding.source();
                        BindingRow {
                            key: binding.key().into(),
                            source: source.key().into(),
                            kind: source.kind().into(),
                            meets: d.accepts_kind(source.kind()),
                        }
                    })
                    .collect();
                result.serving = Some(
                    match (result.bindings.iter().any(|b| b.meets), result.row.verdict) {
                        (true, Verdict::Compatible) => Answer::Serves,
                        (true, Verdict::Indeterminate) => Answer::Undecided,
                        _ => Answer::Cannot,
                    },
                );
            }
        } else if result.row.provided.is_none()
            && arg(args, "obi") != "-"
            && !obi::is_url(arg(args, "obi"))
        {
            // A shared contract read from standard input cannot be read
            // again: the command names its placeholder (STYLE S6).
            let shared = arg(args, "shared-contract");
            let from = if shared == "-" {
                "<shared-contract>"
            } else {
                shared
            };
            let base = [
                "ob",
                "merge",
                arg(args, "obi"),
                from,
                "--operation",
                &result.row.required,
            ];
            for tail in [&["--no-bindings"][..], &["--onto", "<operation>"]] {
                let argv: Vec<String> = base.iter().chain(tail).map(|s| s.to_string()).collect();
                let mut placeholders = Vec::new();
                if shared == "-" {
                    placeholders.push(3);
                }
                if tail.len() == 2 {
                    placeholders.push(argv.len() - 1);
                }
                result.remedies.push(Remedy { argv, placeholders });
            }
        }
        result
    }
    fn identified(&self) -> &'static str {
        match self.row.provided.as_deref() {
            None => "-",
            Some(_) if self.row.identified_by_key => "key",
            _ => "alias",
        }
    }
    fn label(&self) -> &'static str {
        if self.row.provided.is_some() {
            self.row.label()
        } else {
            "missing"
        }
    }
    fn columns(&self) -> [String; 5] {
        [
            text::visible(&self.row.published).into(),
            text::visible(self.row.provided.as_deref().unwrap_or("-")).into(),
            self.identified().into(),
            if self.row.roles.is_empty() {
                "-".into()
            } else {
                self.row.checked_as()
            },
            self.label().into(),
        ]
    }
    fn json(&self) -> Json {
        let r = &self.row;
        let mut object = vec![("publishedName", Json::string(&r.published))];
        if let Some(key) = &r.provided {
            object.extend([
                ("operation", Json::string(key)),
                ("identifiedBy", Json::string(self.identified())),
                (
                    "checkedAs",
                    report::strings(r.roles.iter().copied().map(role_name)),
                ),
            ]);
        }
        object.extend([
            ("verdict", Json::string(r.label())),
            (
                "issues",
                Json::Array(
                    r.issues
                        .iter()
                        .map(|i| {
                            let mut fields = vec![
                                ("issue", Json::string(i.kind)),
                                ("detail", Json::string(&i.detail)),
                            ];
                            if let Some(role) = i.role
                                && r.roles.len() > 1
                            {
                                fields.push(("checkedAs", Json::string(role_name(role))));
                            }
                            Json::Object(fields)
                        })
                        .collect(),
                ),
            ),
        ]);
        if !self.remedies.is_empty() {
            object.push((
                "remedies",
                Json::Array(
                    self.remedies
                        .iter()
                        .map(|remedy| {
                            Json::Object(vec![
                                ("command", Json::string(remedy.command())),
                                (
                                    "argv",
                                    report::strings(remedy.argv.iter().map(String::as_str)),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ));
        }
        if let Some(serving) = self.serving {
            object.push(("serving", Json::string(serving.as_str())));
            object.push((
                "bindings",
                Json::Array(self.bindings.iter().map(BindingRow::json).collect()),
            ));
        }
        Json::Object(object)
    }
}

fn dependency(contract: &Side, key: &str) -> Result<Dependency> {
    if let Some(dep) = contract.doc.dependency(key) {
        return Ok(dep);
    }
    let mut message = format!(
        "no dependency named {} in {}",
        crate::json::quoted(key),
        text::visible(&contract.name)
    );
    let threshold = key.chars().count() / 3;
    if let Some((_, name)) = contract
        .doc
        .dependencies()
        .into_iter()
        .flatten()
        .map(|d| (validate::distance(key, d.key()), d.key().to_owned()))
        .filter(|(distance, _)| *distance <= threshold)
        .min()
    {
        message.push_str(&format!("\nhint: did you mean {}?", text::visible(&name)));
    }
    Err(trouble(message))
}

pub(super) fn run(args: &ArgMatches) -> Result<Status> {
    let mut reader = obi::Reader::default();
    let compared = |placeholder| Operand {
        placeholder,
        consequence: "it cannot be compared",
    };
    let provided = Side::load(&mut reader, arg(args, "obi"), false, compared("<obi>"))?;
    let required = Side::load(
        &mut reader,
        arg(args, "shared-contract"),
        false,
        compared("<shared-contract>"),
    )?;
    let dep = args
        .get_one::<String>("dependency")
        .map(|key| dependency(&required, key))
        .transpose()?;
    let mut keys = selected(args, &required.doc, arg(args, "shared-contract"))?;
    if let Some(d) = &dep {
        keys.insert(d.operation_key().to_owned());
    }
    let roles = Roles::new(&provided.doc, arg(args, "check-as"));
    let mut rows = interface(&required, &provided, &keys, &roles, dep.is_some())?;
    // In published-name order (section 5), now that a row shows the name
    // that identified its operation (an alias of the shared contract's
    // operation sorts under that alias).
    rows.sort_by(|a, b| (&a.published, &a.provided).cmp(&(&b.published, &b.provided)));
    let verdict = Verdict::collapse(rows.iter().map(|r| r.verdict));
    let entries: Vec<_> = rows
        .into_iter()
        .map(|r| Entry::new(r, &provided, dep.as_ref(), args))
        .collect();
    let answer = entries
        .iter()
        .filter_map(|e| e.serving)
        .max()
        .unwrap_or(Answer::Cannot);
    let status = if dep.is_some() {
        answer.status()
    } else {
        status(verdict)
    };
    if args.get_flag("quiet") {
        return Ok(status);
    }
    if arg(args, "format") == "json" {
        report::write(json(
            &provided,
            &required,
            &entries,
            verdict,
            dep.as_ref(),
            answer,
        ))?;
    } else {
        show(&required, &entries, verdict, dep.as_ref(), answer)?;
    }
    let mut err = io::stderr().lock();
    for e in &entries {
        for (i, remedy) in e.remedies.iter().enumerate() {
            let label = if i == 0 {
                "copy it in"
            } else {
                "or claim it for an existing operation"
            };
            writeln!(err, "hint: {label}: {}", remedy.command())?;
        }
    }
    let mut hints = BTreeSet::new();
    for hint in entries.iter().flat_map(|e| &e.row.hints) {
        if hints.insert(hint) {
            writeln!(err, "hint: {hint}")?;
        }
    }
    for hint in undecided_hints(args, &provided, &roles, &entries, dep.is_some()) {
        writeln!(err, "hint: {hint}")?;
    }
    Ok(status)
}

/// The next step for comparisons the profile cannot decide (e2e user
/// tests). An unbound operation is checked both ways by default; when only
/// the consumed side is undecided, a new version of a shared contract is
/// checked as its implementations use it, as realized (J31). Any other
/// undecided difference is judged by hand, with ob diff to list them.
fn undecided_hints(
    args: &ArgMatches,
    provided: &Side,
    roles: &Roles,
    entries: &[Entry],
    dependency: bool,
) -> Vec<String> {
    let defaulted = !dependency
        && args.value_source("check-as") != Some(clap::parser::ValueSource::CommandLine);
    let (mut realized, mut other) = (false, false);
    for entry in entries.iter().filter(|e| e.row.label() == "indeterminate") {
        let consumed_only = entry
            .row
            .issues
            .iter()
            .all(|i| i.role == Some(Role::Consumed));
        let unbound = entry
            .row
            .provided
            .as_deref()
            .and_then(|key| provided.doc.operation(key))
            .is_some_and(|op| roles.defaulted(&op));
        if defaulted && unbound && consumed_only {
            realized = true;
        } else {
            other = true;
        }
    }
    let mut hints = Vec::new();
    if realized {
        hints.push(format!(
            "ob compat {} {} --check-as realized checks unbound operations as realized only",
            validate::operand(arg(args, "obi"), "<obi>"),
            validate::operand(arg(args, "shared-contract"), "<shared-contract>")
        ));
    }
    // Each row already names the position and, where the documents say, the
    // cause. What is left is the judgement, also between two versions of a
    // document, where neither can change to match (e2e2-contracts).
    if other {
        hints.push(format!(
            "ob diff {} {} lists the differences to judge by hand",
            validate::operand(arg(args, "shared-contract"), "<shared-contract>"),
            validate::operand(arg(args, "obi"), "<obi>")
        ));
    }
    hints
}
fn json(
    provided: &Side,
    required: &Side,
    entries: &[Entry],
    verdict: Verdict,
    dep: Option<&Dependency>,
    answer: Answer,
) -> Json {
    let mut object = vec![
        ("formatVersion", Json::Number(1)),
        ("document", Json::string(&provided.name)),
        ("sharedContract", Json::string(&required.name)),
        ("profile", Json::string(PROFILE)),
        ("verdict", Json::string(name(verdict))),
        (
            "operations",
            Json::Array(entries.iter().map(Entry::json).collect()),
        ),
    ];
    if let Some(d) = dep {
        let mut fields = vec![
            ("key", Json::string(d.key())),
            ("operation", Json::string(d.operation_key())),
        ];
        if let Some(kinds) = d.kinds() {
            fields.push(("kinds", report::strings(kinds)));
        }
        fields.push(("answer", Json::string(answer.as_str())));
        object.push(("dependency", Json::Object(fields)));
    }
    Json::Object(object)
}
fn show(
    required: &Side,
    entries: &[Entry],
    verdict: Verdict,
    dep: Option<&Dependency>,
    answer: Answer,
) -> io::Result<()> {
    let title = [required.doc.name(), required.doc.version()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(" ({})", text::visible(&title))
    };
    let count = entries
        .iter()
        .map(|e| &e.row.required)
        .collect::<BTreeSet<_>>()
        .len();
    let scope = dep.map_or_else(
        || format!("{count} operation{}", if count == 1 { "" } else { "s" }),
        |d| format!("dependency {}", text::visible(d.key())),
    );
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{}{title}: {scope}, profile {PROFILE}",
        text::visible(&required.name)
    )?;
    if let Some(d) = dep {
        write!(out, "consumes {}", text::visible(d.operation_key()))?;
        if let Some(kinds) = d.kinds() {
            write!(
                out,
                "; kinds {}",
                text::visible(&kinds.collect::<Vec<_>>().join(", "))
            )?;
        }
        writeln!(out)?;
    }
    show_operations(&mut out, entries)?;
    let counts: Vec<_> = [
        "compatible",
        "incompatible",
        "indeterminate",
        "error",
        "missing",
    ]
    .iter()
    .filter_map(|label| {
        let n = entries.iter().filter(|e| e.label() == *label).count();
        (n != 0).then(|| format!("{n} {label}"))
    })
    .collect();
    let count = if counts.is_empty() {
        "0 operations".into()
    } else {
        counts.join(", ")
    };
    writeln!(out, "\nverdict: {} ({count})", name(verdict))?;
    if let Some(d) = dep {
        let key = text::visible(d.key());
        if let Some(entry) = entries.iter().find(|e| e.serving == Some(Answer::Serves)) {
            let bindings = entry
                .bindings
                .iter()
                .filter(|b| b.meets)
                .map(|b| b.key.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                out,
                "answer: {} serves {key}, through {}",
                text::visible(entry.row.provided.as_deref().unwrap_or("-")),
                text::visible(&bindings)
            )?;
        } else if answer == Answer::Undecided {
            writeln!(
                out,
                "answer: no verdict for {key}, because {}",
                why(entries)
            )?;
        } else {
            writeln!(
                out,
                "answer: no operation can serve {key}, because {}",
                why(entries)
            )?;
        }
    }
    Ok(())
}
/// Why each identified operation does not serve a dependency, so the answer
/// line never contradicts the verdict line above it without a reason.
fn why(entries: &[Entry]) -> String {
    let reasons: Vec<String> = entries
        .iter()
        .filter(|e| e.serving != Some(Answer::Serves))
        .map(|e| {
            let Some(key) = e.row.provided.as_deref() else {
                return e
                    .row
                    .issues
                    .first()
                    .map_or_else(|| "no operation corresponds".into(), |i| i.detail.clone());
            };
            let key = text::visible(key);
            if e.bindings.is_empty() {
                format!("{key} has no binding")
            } else if !e.bindings.iter().any(|b| b.meets) {
                format!("no binding of {key} meets the kinds")
            } else if e.row.verdict == Verdict::Incompatible {
                format!("{key} is incompatible")
            } else if e.row.label() == "error" {
                format!("the comparison of {key} failed")
            } else {
                format!("the comparison of {key} is indeterminate")
            }
        })
        .collect();
    reasons.join("; ")
}
fn show_operations(out: &mut impl Write, entries: &[Entry]) -> io::Result<()> {
    let header = [
        "PUBLISHED NAME",
        "OPERATION",
        "IDENTIFIED BY",
        "CHECKED AS",
        "VERDICT",
    ]
    .map(String::from);
    let rows: Vec<_> = std::iter::once(header)
        .chain(entries.iter().map(Entry::columns))
        .collect();
    let widths = crate::output::widths(rows.iter().map(|row| row.as_slice()));
    writeln!(out, "\n{}", crate::output::row(&rows[0], &widths))?;
    for (entry, cells) in entries.iter().zip(&rows[1..]) {
        writeln!(out, "{}", crate::output::row(cells, &widths))?;
        for issue in &entry.row.issues {
            if !issue.text.is_empty() {
                let role = issue
                    .role
                    .filter(|_| entry.row.roles.len() > 1)
                    .map(|r| format!(" (checked as {})", role_name(r)))
                    .unwrap_or_default();
                writeln!(out, "  {}{role}", text::visible(&issue.text))?;
            }
        }
        if entry.serving.is_some() && entry.bindings.is_empty() {
            writeln!(out, "  bindings   none")?;
        }
        show_bindings(out, &entry.bindings)?;
    }
    Ok(())
}
fn show_bindings(out: &mut impl Write, bindings: &[BindingRow]) -> io::Result<()> {
    let rows: Vec<_> = bindings
        .iter()
        .enumerate()
        .map(|(i, b)| {
            [
                if i == 0 {
                    "bindings".into()
                } else {
                    String::new()
                },
                text::visible(&b.key).into(),
                text::visible(&b.source).into(),
                text::visible(&b.kind).into(),
                if b.meets {
                    "meets the kinds".into()
                } else {
                    "does not meet the kinds".into()
                },
            ]
        })
        .collect();
    let widths = crate::output::widths(rows.iter().map(|row| row.as_slice()));
    for row in rows {
        writeln!(out, "  {}", crate::output::row(&row, &widths))?;
    }
    Ok(())
}
