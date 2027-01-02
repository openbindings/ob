use super::{profile::*, *};
use crate::json::{Json, Members};
use ob_compat::dependency::{Checked, Serving, Unresolved, resolve};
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
/// The report's word for what an operation, or the dependency, answers.
fn serving_word(serving: Serving) -> &'static str {
    match serving {
        Serving::Cannot => "cannot-serve",
        Serving::Undecided => "no-verdict",
        Serving::Serves => "serves",
    }
}
fn serving_status(serving: Serving) -> Status {
    match serving {
        Serving::Cannot => Status::No,
        Serving::Undecided => Status::NoVerdict,
        Serving::Serves => Status::Done,
    }
}
/// The merge that copies a missing operation in: its arguments.
struct Merge {
    argv: Vec<String>,
}
impl Merge {
    fn command(&self) -> String {
        report::command(&self.argv)
    }
}
/// A missing operation's two ways to be answered (choices 19, 74): first
/// the published name an operation that already does the job claims by
/// carrying it among its aliases, written in the editor; then the merge
/// that copies its declaration in, which serves no caller until it is bound.
struct Remedies {
    alias: String,
    merge: Merge,
}
impl Remedies {
    fn json(&self) -> Json {
        Json::Array(vec![
            Json::Object(vec![
                ("remedy", Json::string("alias")),
                ("alias", Json::string(&self.alias)),
            ]),
            Json::Object(vec![
                ("remedy", Json::string("merge")),
                ("command", Json::string(self.merge.command())),
                (
                    "argv",
                    report::strings(self.merge.argv.iter().map(String::as_str)),
                ),
            ]),
        ])
    }
}
struct Entry {
    row: Row,
    remedies: Option<Remedies>,
    bindings: Vec<BindingRow>,
    serving: Option<Serving>,
    /// The identified operation has no bindings, whether or not a
    /// dependency consumes it, as the interfaces use the word (choices 5,
    /// 74).
    unbound: bool,
    /// The identified operation has neither bindings nor a dependency that
    /// consumes it, so it is checked as --check-as says.
    defaulted: bool,
    /// Defaulted in a document with bindings, which describes software that
    /// serves operations: one it does not serve, which the row notes, the
    /// verdict line counts and the hints offer to bind (choices 73, 74). A
    /// consumed operation is checked as the document's own call, where a
    /// binding plays no part, so it is none of these. With --dependency, the
    /// bindings are listed instead.
    unserved: bool,
}
impl Entry {
    fn new(
        row: Row,
        required: &Side,
        doc: &Side,
        roles: &Roles,
        dep: Option<&Checked>,
        args: &ArgMatches,
    ) -> Self {
        let operation = row
            .provided
            .as_deref()
            .and_then(|key| doc.doc.operation(key));
        let unbound = operation
            .as_ref()
            .is_some_and(|op| op.bindings().is_empty());
        let defaulted = operation.as_ref().is_some_and(|op| roles.undeclared(op));
        let serves = doc
            .doc
            .document()
            .value()
            .view()
            .get("bindings")
            .and_then(|b| b.members())
            .is_some_and(|mut m| m.next().is_some());
        let mut result = Self {
            row,
            remedies: None,
            bindings: vec![],
            serving: None,
            unbound,
            defaulted,
            unserved: defaulted && serves && dep.is_none(),
        };
        if let Some(checked) = dep {
            // ob_compat's answer for the operation, from the SDK's
            // comparison and kind match.
            let candidate = (result.row.provided.as_deref())
                .and_then(|key| checked.candidates().iter().find(|c| c.operation() == key));
            if let Some(candidate) = candidate {
                result.bindings = candidate
                    .bindings()
                    .iter()
                    .map(|(binding, meets)| {
                        let source = binding.source();
                        BindingRow {
                            key: binding.key().into(),
                            source: source.key().into(),
                            kind: source.kind().into_owned(),
                            meets: *meets,
                        }
                    })
                    .collect();
                result.serving = Some(candidate.serving());
            }
        } else if !doc.doc.retains_native_chains()
            && result.row.provided.is_none()
            && !required.consumed_only(&result.row.required)
            && arg(args, "obi") != "-"
            && !obi::read_only(arg(args, "obi"))
        {
            // A shared contract read from standard input cannot be read
            // again: the command names its placeholder (STYLE S6).
            let shared = arg(args, "shared-contract");
            let word = obi::word(shared);
            let from = match shared {
                "-" => "<shared-contract>",
                shared => word.as_deref().unwrap_or(shared),
            };
            let argv = [
                "ob",
                "merge",
                arg(args, "obi"),
                from,
                "--operation",
                &result.row.required,
                "--no-bindings",
            ]
            .map(str::to_owned)
            .to_vec();
            result.remedies = Some(Remedies {
                alias: result.row.published.clone(),
                merge: Merge { argv },
            });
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
                ("unbound", Json::Bool(self.unbound)),
                (
                    "namesNotCarried",
                    report::strings(r.not_carried.iter().map(String::as_str)),
                ),
                ("notCompared", report::not_compared(&r.not_compared)),
            ]);
        }
        object.extend([
            ("verdict", Json::string(r.label())),
            ("issues", report::issues(&r.issues)),
        ]);
        if let Some(remedies) = &self.remedies {
            object.push(("remedies", remedies.json()));
        }
        if let Some(serving) = self.serving {
            object.push(("serving", Json::string(serving_word(serving))));
            object.push((
                "bindings",
                Json::Array(self.bindings.iter().map(BindingRow::json).collect()),
            ));
        }
        Json::Object(object)
    }
}

/// The dependency `key` of `contract`, the second argument. Where the other
/// argument declares it instead, the arguments were likely given the other
/// way round, and the hint gives the command in the order the check needs:
/// the candidate first, then the document that declares the dependency
/// (choice 79).
fn dependency(contract: &Side, candidate: &Side, key: &str) -> Result<Dependency> {
    let unresolved = match resolve(&contract.doc, &candidate.doc, key) {
        Ok(dep) => return Ok(dep),
        Err(unresolved) => unresolved,
    };
    if unresolved == Unresolved::DeclaredByCandidate {
        return Err(trouble(format!(
            "no dependency named {} in {}\nhint: {} declares {}; give it second: ob compat {} {} --dependency {}",
            crate::json::quoted(key),
            text::visible(&contract.name),
            text::visible(&candidate.name),
            text::visible(key),
            validate::operand(&contract.argument, "<obi>"),
            validate::operand(&candidate.argument, "<shared-contract>"),
            text::visible(&text::shell(key))
        )));
    }
    let keys = crate::names::keys(contract.doc.document().value().view(), "dependencies");
    let operand = validate::operand(&contract.argument, contract.placeholder);
    let there = crate::names::There {
        holder: "it",
        noun: ("dependency", "dependencies"),
        names: &keys,
        list: Some(format!("ob show {operand}")),
    };
    let message = format!(
        "no dependency named {} in {}",
        crate::json::quoted(key),
        text::visible(&contract.name)
    );
    Err(trouble(crate::names::unknown(
        &message,
        key,
        keys.iter().copied(),
        &there,
    )))
}

pub(super) fn run(args: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let mut reader = obi::Reader::new(warnings);
    let compared = |placeholder| Operand {
        placeholder,
        consequence: "it cannot be compared",
    };
    let provided = Side::load(&mut reader, args, "obi", false, compared("<obi>"))?;
    let required = Side::load(
        &mut reader,
        args,
        "shared-contract",
        false,
        compared("<shared-contract>"),
    )?;
    let dep = args
        .get_one::<String>("dependency")
        .map(|key| dependency(&required, &provided, key))
        .transpose()?;
    let mut keys = selected(args, &required)?;
    if let Some(d) = &dep {
        keys.insert(d.operation_key().into_owned());
    }
    let roles = Roles::new(&provided.doc, role(arg(args, "check-as")));
    // In the shared contract's document order (profile::interface). A
    // dependency's operation is ob_compat's check alone.
    let (checked, rows) = match &dep {
        Some(d) => {
            let (checked, rows) = dependency_interface(&required, &provided, d)?;
            (Some(checked), rows)
        }
        None => (None, interface(&required, &provided, &keys, &roles)?),
    };
    // <obi>'s operations that no published name of the shared contract
    // identifies, which are never checked (an added operation is
    // compatible, the profile says): listed only when every operation of
    // the shared contract was checked (choice 73).
    let additional = keys.is_empty().then(|| {
        let identified: BTreeSet<&str> =
            rows.iter().filter_map(|r| r.provided.as_deref()).collect();
        crate::names::keys(provided.doc.document().value().view(), "operations")
            .into_iter()
            .filter(|key| !identified.contains(key))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    // With --operation, how many of the shared contract's operations were
    // checked, as --at's result line says which part (choice 79).
    let of = (!keys.is_empty() && dep.is_none())
        .then(|| crate::names::keys(required.doc.document().value().view(), "operations").len());
    let verdict = Verdict::collapse(rows.iter().map(|r| r.verdict));
    let entries: Vec<_> = rows
        .into_iter()
        .map(|r| Entry::new(r, &required, &provided, &roles, checked.as_ref(), args))
        .collect();
    let answer = checked.as_ref().map_or(Serving::Cannot, Checked::answer);
    let status = if dep.is_some() {
        serving_status(answer)
    } else {
        status(verdict)
    };
    if args.get_flag("quiet") {
        return Ok(status);
    }
    let shown = if arg(args, "format") == "json" {
        let members = json(
            &provided,
            &required,
            &entries,
            verdict,
            additional.as_deref(),
            dep.as_ref(),
            answer,
        );
        if crate::native::enabled(args) {
            crate::json::native_report(members, warnings)
        } else {
            report::write(members, warnings)
        }
    } else {
        show(
            &provided,
            &required,
            &entries,
            Summary {
                verdict,
                additional: additional.as_deref(),
                of,
            },
            dep.as_ref(),
            checked.as_ref(),
        )
    };
    match shown {
        // A reader that went away leaves the comparison's answer.
        Err(error) if crate::output::gone(&error) => return Ok(status),
        shown => shown?,
    }
    if crate::native::enabled(args) {
        return Ok(status);
    }
    let mut err = crate::output::stderr();
    missing_hints(&mut err, &entries)?;
    let mut hints = BTreeSet::new();
    for hint in entries.iter().flat_map(|e| &e.row.hints) {
        if hints.insert(hint) {
            writeln!(err, "hint: {hint}")?;
        }
    }
    for hint in undecided_hints(args, (&provided, &required), &entries, dep.is_some()) {
        writeln!(err, "hint: {hint}")?;
    }
    for hint in binding_hints(args, &entries) {
        writeln!(err, "hint: {hint}")?;
    }
    Ok(status)
}

/// The identified operations a document with bindings does not serve, each
/// once, in the rows' order, although several published names may identify
/// one: the rows note them, the verdict line counts them (choice 74) and the
/// hints name the step.
fn unserved(entries: &[Entry]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    entries
        .iter()
        .filter(|e| e.unserved)
        .filter_map(|e| e.row.provided.as_deref())
        .filter(|key| seen.insert(*key))
        .collect()
}

/// The identified operations with no binding that no dependency consumes,
/// each once: the verdict line counts them, even in a document with no
/// bindings at all, while only one with bindings notes them in its rows and
/// hints (choices 74, 79).
fn unconsumed(entries: &[Entry]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    entries
        .iter()
        .filter(|e| e.defaulted)
        .filter_map(|e| e.row.provided.as_deref())
        .filter(|key| seen.insert(*key))
        .collect()
}

/// The two ways to bind the operations a document with bindings does not
/// serve, each hint once however many rows note one (STYLE S6), since the
/// step is the same for each (choice 74).
fn binding_hints(args: &ArgMatches, entries: &[Entry]) -> Vec<String> {
    bind(arg(args, "obi"), &unserved(entries))
}

/// The two ways to bind `unbound`, operations of the document `obi` that
/// have no binding, in compat's hints and ob invoke's list (choice 74). A
/// pull binds an operation a source offers to the document's operation
/// whose key or alias identifies it with equal schemas (the pull's
/// "reused"), so it comes first, then the editor. A pull changes the
/// document. For a URL (R1) suggest only the editor.
pub(crate) fn bind(obi: &str, unbound: &[&str]) -> Vec<String> {
    let (pull, editor) = match unbound {
        [] => return vec![],
        [one] => (
            "binds it when a source offers it under one of its names".to_owned(),
            format!("write a binding for {} in your editor", text::visible(one)),
        ),
        _ => (
            "binds each operation that has none when a source offers it under one of its names"
                .into(),
            "write a binding in your editor for each operation that has none".into(),
        ),
    };
    let editor = format!("{editor}; ob help obi shows the smallest binding");
    if obi::read_only(obi) {
        return vec![editor];
    }
    vec![
        format!("ob source pull {} {pull}", validate::operand(obi, "<obi>")),
        format!("or {editor}"),
    ]
}

/// The two ways to answer the missing operations, in their remedies' order
/// (J8; choice 74): the claim, then the copy of the declaration, which still
/// needs a binding to serve a caller. Several missing operations share the
/// two hints, so the lines do not grow with their number (e2e4-newcomer
/// C-n, e2e4-contracts F8): the claim is the same edit for each, and one
/// command copies them all in, which a user can shorten. Each JSON entry
/// keeps its own.
fn missing_hints(err: &mut impl Write, entries: &[Entry]) -> io::Result<()> {
    let missing: Vec<&Remedies> = entries.iter().filter_map(|e| e.remedies.as_ref()).collect();
    let [first, rest @ ..] = missing.as_slice() else {
        return Ok(());
    };
    if rest.is_empty() {
        writeln!(
            err,
            "hint: claim it for an operation that already does the job: add {} to its aliases",
            text::visible(&first.alias)
        )?;
        return writeln!(
            err,
            "hint: or copy in its declaration, then bind it: {}",
            first.merge.command()
        );
    }
    writeln!(
        err,
        "hint: claim each for an operation that already does the job: add its published name to that operation's aliases"
    )?;
    // `ob merge <obi> <shared-contract>`.
    let head = &first.merge.argv[..4];
    let mut all = head.to_vec();
    for remedies in &missing {
        all.extend_from_slice(&remedies.merge.argv[4..6]);
    }
    all.push("--no-bindings".into());
    writeln!(
        err,
        "hint: or copy in their declarations, then bind them:\n    {}",
        report::command(&all)
    )
}

/// What to show to judge an undecided row by hand in one document, and the
/// `ob show` command: the named schema its slots only reference, where
/// every position the row names lies (choice 74), or else the operation.
fn judged(side: &Side, operand: &str, entry: &Entry, key: Option<&str>) -> (&'static str, String) {
    let key = key.unwrap_or_default();
    let slots: BTreeSet<&str> = entry.row.issues.iter().filter_map(|i| i.slot).collect();
    let schemas: BTreeSet<_> = slots
        .into_iter()
        .map(|slot| referenced(side, key, slot))
        .collect();
    let (what, part) = match Vec::from_iter(schemas).as_slice() {
        [Some(schema)] => ("schema", format!("schemas/{schema}")),
        _ => ("operation", key.to_owned()),
    };
    (
        what,
        format!("ob show {operand} {}", text::visible(&text::shell(&part))),
    )
}

/// Whether the run would be compatible with --check-as realized: it is not
/// now, and each row that is not compatible is of an operation --check-as
/// decides for and fails only as consumed.
fn only_consumed_fails(entries: &[Entry]) -> bool {
    let mut failing = entries
        .iter()
        .filter(|e| e.row.verdict != Verdict::Compatible)
        .peekable();
    let consumed = |i: &Issue| i.role == Some(Role::Consumed);
    failing.peek().is_some() && failing.all(|e| e.defaulted && e.row.issues.iter().all(consumed))
}

/// The next step after a result that is not compatible. An unbound
/// operation is checked both ways by default, and the rows say whose
/// callers each side breaks. When only the consumed side (callers of <obi>
/// served by an implementation of <shared-contract>) fails in the whole run,
/// --check-as realized asks the narrower question a new version is often
/// checked for: whether <obi> serves the callers of <shared-contract> (J31).
/// The hint names that question, so it hides no break the default found, and
/// prints only where the run it names would be compatible (STYLE S6, choice
/// 77); it is the run just made with --check-as chosen, so it keeps each
/// --operation given, which selected what was compared (panel g16, Sol 6).
/// Any other undecided pair is judged by hand, with the two operations side
/// by side, or the named schemas their slots only reference.
fn undecided_hints(
    args: &ArgMatches,
    sides: (&Side, &Side),
    entries: &[Entry],
    dependency: bool,
) -> Vec<String> {
    let (provided, required) = sides;
    let defaulted = !dependency
        && args.value_source("check-as") != Some(clap::parser::ValueSource::CommandLine);
    let (obi, shared) = (
        validate::operand(arg(args, "obi"), "<obi>"),
        validate::operand(arg(args, "shared-contract"), "<shared-contract>"),
    );
    if defaulted && only_consumed_fails(entries) {
        let selection: String = operations(args)
            .map(|name| format!(" --operation {}", text::visible(&text::shell(name))))
            .collect();
        return vec![format!(
            "ob compat {obi} {shared}{selection} --check-as realized checks only whether {} serves the callers of {}",
            text::visible(&provided.name),
            text::visible(&required.name)
        )];
    }
    let mut hints = Vec::new();
    for entry in entries.iter().filter(|e| e.row.provided.is_some()) {
        if entry.row.label() == "indeterminate" {
            // Each row already names the position and, where the documents
            // say, the cause. What is left is the judgement, also between
            // two versions of a document (e2e3-contracts).
            let ours = judged(provided, &obi, entry, entry.row.provided.as_deref());
            let theirs = judged(required, &shared, entry, Some(&entry.row.required));
            let what = if ours.0 == theirs.0 {
                format!("the two {}s", ours.0)
            } else {
                format!("the {} and the {}", ours.0, theirs.0)
            };
            // Rows that reference the same two schemas share one next step
            // (STYLE S6).
            let hint = format!(
                "to judge by hand, compare {what}:\n    {}\n    {}",
                ours.1, theirs.1
            );
            if !hints.contains(&hint) {
                hints.push(hint);
            }
        }
    }
    hints
}
fn json(
    provided: &Side,
    required: &Side,
    entries: &[Entry],
    verdict: Verdict,
    additional: Option<&[String]>,
    dep: Option<&Dependency>,
    answer: Serving,
) -> Members {
    let mut object = vec![
        ("document", Json::string(&provided.name)),
        ("sharedContract", Json::string(&required.name)),
        ("profile", Json::string(PROFILE)),
        ("profileVersion", Json::string(PROFILE_VERSION)),
        ("verdict", Json::string(name(verdict))),
    ];
    if let Some(keys) = additional {
        object.push((
            "additionalOperations",
            report::strings(keys.iter().map(String::as_str)),
        ));
    }
    object.push((
        "operations",
        Json::Array(entries.iter().map(Entry::json).collect()),
    ));
    if let Some(d) = dep {
        let mut fields = vec![
            ("key", Json::string(d.key())),
            ("operation", Json::string(d.operation_key())),
        ];
        if let Some(kinds) = d.kinds() {
            fields.push(("kinds", Json::Array(kinds.map(Json::string).collect())));
        }
        fields.push(("answer", Json::string(serving_word(answer))));
        object.push(("dependency", Json::Object(fields)));
    }
    object
}
/// What the text report says of the run as a whole: the verdict, the
/// operations listed after the table, and, with --operation, how many
/// operations the shared contract has.
struct Summary<'a> {
    verdict: Verdict,
    additional: Option<&'a [String]>,
    of: Option<usize>,
}
fn show(
    provided: &Side,
    required: &Side,
    entries: &[Entry],
    summary: Summary<'_>,
    dep: Option<&Dependency>,
    checked: Option<&Checked>,
) -> io::Result<()> {
    let Summary {
        verdict,
        additional,
        of,
    } = summary;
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
    let scope = match (dep, of) {
        (Some(d), _) => format!("dependency {}", text::visible(d.key())),
        (None, Some(total)) => {
            format!(
                "{count} of {total} operation{}",
                if total == 1 { "" } else { "s" }
            )
        }
        (None, None) => format!("{count} operation{}", if count == 1 { "" } else { "s" }),
    };
    let mut out = crate::output::stdout();
    writeln!(
        out,
        "{}{title}: {scope}, profile {PROFILE} {PROFILE_VERSION}",
        text::visible(&required.name)
    )?;
    if let Some(d) = dep {
        write!(out, "consumes {}", text::visible(&d.operation_key()))?;
        if let Some(kinds) = d.kinds() {
            write!(
                out,
                "; kinds {}",
                text::visible(&kinds.collect::<Vec<_>>().join(", "))
            )?;
        }
        writeln!(out)?;
    }
    show_operations(&mut out, provided, required, entries)?;
    // Apart from the result, which they never change.
    if let Some(keys @ [_, ..]) = additional {
        let shown: Vec<_> = keys
            .iter()
            .take(crate::names::LISTED)
            .map(|key| text::visible(key))
            .collect();
        let rest = keys.len() - shown.len();
        let more = if rest == 0 {
            String::new()
        } else {
            format!(" and {rest} more")
        };
        writeln!(
            out,
            "\nnot in {}: {}{more}",
            text::visible(&required.name),
            shown.join(", ")
        )?;
    }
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
    // What the rows note, after the counts: the slots not compared, then the
    // operations with no binding. The profile skips a slot only one document
    // states, and a binding is a declaration, so the verdict stays (choices
    // 74, 76).
    let skipped = match entries.iter().map(|e| e.row.not_compared.len()).sum() {
        0 => String::new(),
        1 => "; 1 slot not compared".into(),
        n => format!("; {n} slots not compared"),
    };
    let unbound = match unconsumed(entries).len() {
        0 => String::new(),
        1 => "; 1 has no binding".into(),
        n => format!("; {n} have no binding"),
    };
    // With --dependency the answer decides, so it is the one result line;
    // each row still shows its own verdict (and JSON keeps the summary).
    if dep.is_none() {
        writeln!(
            out,
            "\nverdict: {} ({count}{skipped}{unbound})",
            name(verdict)
        )?;
    }
    if let (Some(d), Some(checked)) = (dep, checked) {
        writeln!(out)?;
        let key = text::visible(d.key());
        // The operation ob_compat names: the first that serves, in the
        // candidate's order, which is the rows' order too.
        let serves = checked.first_serving().and_then(|candidate| {
            entries
                .iter()
                .find(|e| e.row.provided.as_deref() == Some(candidate.operation()))
        });
        if let Some(entry) = serves {
            let bindings = entry
                .bindings
                .iter()
                .filter(|b| b.meets)
                .map(|b| b.key.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            // The comparison is compatible, so a slot it skipped is not one
            // it found compatible (choice 76).
            let slots: Vec<_> = entry.row.not_compared.iter().map(|n| n.slot).collect();
            let skipped = if slots.is_empty() {
                String::new()
            } else {
                format!(" ({} not compared)", slots.join(" and "))
            };
            writeln!(
                out,
                "answer: {} serves {key}, through {}{skipped}",
                text::visible(entry.row.provided.as_deref().unwrap_or("-")),
                text::visible(&bindings)
            )?;
        } else if checked.answer() == Serving::Undecided {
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
        .filter(|e| e.serving != Some(Serving::Serves))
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
fn show_operations(
    out: &mut impl Write,
    provided: &Side,
    required: &Side,
    entries: &[Entry],
) -> io::Result<()> {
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
        if let (Some(key), [_, ..]) = (&entry.row.provided, entry.row.not_carried.as_slice()) {
            let names: Vec<_> = entry
                .row
                .not_carried
                .iter()
                .map(|n| text::visible(n))
                .collect();
            writeln!(
                out,
                "  {} does not carry {}, which {} publishes for it",
                text::visible(key),
                text::series(&names, "or"),
                text::visible(&required.name)
            )?;
        }
        if let (true, Some(key)) = (entry.unserved, &entry.row.provided) {
            writeln!(
                out,
                "  {} has no binding in {}",
                text::visible(key),
                text::visible(&provided.name)
            )?;
        }
        for unstated in &entry.row.not_compared {
            writeln!(out, "  {}", unstated.line())?;
        }
        for line in entry.row.lines(required, provided) {
            writeln!(out, "  {line}")?;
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
