use crate::{
    exit::Status,
    install::{
        bridge,
        resolve::{self, Choice},
    },
    json::{self, Json},
    kinds::{Provider, Registry},
    output::Warnings,
    text::{self, visible},
};
use clap::ArgMatches;
use openbindings::{JsonRef, JsonValue};
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::{
    CHECK_SOURCE, CancellationToken, DescribeKindRequest, KindDescription, KindDescriptorExt,
    LIST_KINDS,
};
use openbindings_source_pull::PULL_SOURCE;
use std::borrow::Cow;
use std::io::{self, Write};

const OPS: [(&str, &str); 3] = [
    ("check", CHECK_SOURCE),
    ("pull", PULL_SOURCE),
    ("invoke", INVOKE_BINDING),
];

/// ob kind [<kind>]: with no kind, the kinds this ob supports (every
/// delegate's answer is needed); given one, its description and, for pull
/// and invoke, the provider ob would use and why (choice 68), for which
/// every registered delegate is asked.
pub(crate) fn run(args: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let kind = args.get_one::<String>("kind");
    let installed = match kind {
        Some(kind) => crate::installed_kinds::survey(kind, warnings),
        None => crate::installed_kinds::registry(warnings).map(|r| (r, Vec::new())),
    };
    let (registry, jobs) = match installed {
        Ok(found) => found,
        Err(e) => {
            let mut err = crate::output::stderr();
            crate::output::message(&mut err, "error", e.text(), &[], &e.hints)?;
            return Ok(e.status.code());
        }
    };
    let json = args
        .get_one::<String>("format")
        .is_some_and(|s| s == "json");
    let mut out = crate::output::stdout();
    let mut err = crate::output::stderr();
    let status = match kind {
        Some(kind) => runtime.block_on(describe(
            &registry, &jobs, kind, json, &mut out, &mut err, warnings,
        ))?,
        None => runtime.block_on(list(&registry, json, &mut out, &mut err, warnings))?,
    };
    Ok(status.code())
}

/// The operations a kind is supported for, or `none` as the place it goes
/// says that there are none (STYLE S8, S9).
fn labels(supports: &[String], none: &str) -> String {
    if supports.is_empty() {
        return none.to_owned();
    }
    let known = OPS
        .iter()
        .filter(|(_, key)| supports.iter().any(|s| s == key))
        .map(|(name, _)| (*name).to_owned());
    let other = supports
        .iter()
        .filter(|op| !OPS.iter().any(|(_, key)| op == key))
        .map(|op| visible(op).into_owned());
    known.chain(other).collect::<Vec<_>>().join(", ")
}
fn origin(id: &str) -> String {
    if id == "built-in" {
        "built in".into()
    } else {
        format!("delegate {}", visible(id))
    }
}
/// The provider as a table cell, with the preview mark ob kind <kind> shows.
fn provider_cell(id: &str, preview: bool) -> String {
    if preview {
        format!("{} (preview)", origin(id))
    } else {
        origin(id)
    }
}

async fn list(
    registry: &Registry,
    as_json: bool,
    out: &mut impl Write,
    err: &mut impl Write,
    warnings: &Warnings,
) -> io::Result<Status> {
    let mut kinds = Vec::new();
    let mut unasked: Vec<_> = registry
        .unasked()
        .into_iter()
        .zip(registry.causes().into_iter().cloned())
        .collect();
    let assembled = unasked.len();
    // A descriptor advertises every kind it provides. Query it once per
    // registration even if multiple entries are installed for selection.
    let mut asked = std::collections::BTreeSet::new();
    for provider in registry.iter() {
        let id = provider.origin();
        if unasked.iter().any(|(known, _)| *known == id)
            || provider.summary().is_none() && id != "built-in" && !asked.insert(id)
        {
            continue;
        }
        let listed = if let Some(summary) = provider.summary() {
            vec![summary.clone()]
        } else {
            match provider
                .descriptor()
                .list_kinds(CancellationToken::new())
                .await
            {
                Ok(listed) => listed,
                Err(e) if id != "built-in" => {
                    unasked.push((id, bridge::unanswered(LIST_KINDS, &e).cause()));
                    continue;
                }
                Err(e) => {
                    return Err(io::Error::other(format!(
                        "could not read the built-in kind descriptor for {}: {e}\nhint: report this with the ob version",
                        visible(provider.kind())
                    )));
                }
            }
        };
        for (index, summary) in listed.into_iter().enumerate() {
            let kind = summary.kind().as_str().ok_or_else(|| {
                io::Error::other(format!(
                    "invalid advertised kind from {} at /{index}/kind\nhint: return a Unicode kind name",
                    visible(id)
                ))
            })?;
            if id == "built-in" && kind != provider.kind() {
                continue;
            }
            let supports = summary
                .supports()
                .map(|s| String::from_utf16_lossy(&s.utf16_units().collect::<Vec<_>>()))
                .collect::<Vec<_>>();
            kinds.push((kind.into_owned(), supports, id, provider.preview()));
        }
    }
    // Assembling the registry already warned about its unasked delegates.
    for (id, cause) in &unasked[assembled..] {
        warnings.add(bridge::warning(id, cause, ""));
    }
    warnings.print(err)?;
    if as_json {
        let rows = kinds
            .into_iter()
            .map(|(k, s, id, preview)| {
                let mut row = vec![
                    ("kind", Json::string(k)),
                    (
                        "supports",
                        Json::Array(s.into_iter().map(Json::string).collect()),
                    ),
                    ("provider", Json::string(id)),
                ];
                // Present only for a preview, as ob kind <kind> marks it.
                if preview {
                    row.push(("preview", Json::Bool(true)));
                }
                Json::Object(row)
            })
            .collect();
        let unavailable = unasked
            .into_iter()
            .map(|(id, cause)| {
                let mut fields = vec![("delegate", Json::string(id))];
                fields.extend(resolve::unavailable(&cause));
                Json::Object(fields)
            })
            .collect();
        json::report(
            out,
            vec![
                ("kinds", Json::Array(rows)),
                ("unasked", Json::Array(unavailable)),
            ],
            warnings,
        )?;
    } else {
        let rows = kinds
            .into_iter()
            .map(|(k, s, id, preview)| {
                (
                    visible(&k).into_owned(),
                    labels(&s, "-"),
                    provider_cell(id, preview),
                )
            })
            .collect::<Vec<_>>();
        let mut table = vec![[
            "KIND".to_owned(),
            "SUPPORTS".to_owned(),
            "PROVIDER".to_owned(),
        ]];
        table.extend(
            rows.into_iter()
                .map(|(kind, support, origin)| [kind, support, origin]),
        );
        let widths = crate::output::widths(table.iter().map(|row| row.as_slice()));
        for row in table {
            writeln!(
                out,
                "{}",
                crate::output::row_with_gaps(&row, &widths, &[3, 4])
            )?;
        }
    }
    Ok(Status::Done)
}

async fn describe(
    registry: &Registry,
    jobs: &[Choice],
    kind: &str,
    as_json: bool,
    out: &mut impl Write,
    err: &mut impl Write,
    warnings: &Warnings,
) -> io::Result<Status> {
    let req = match DescribeKindRequest::new(kind) {
        Ok(request) => request,
        Err(_) => {
            crate::output::diagnostic(err, "error", "the kind must be a nonempty exact string")?;
            return Ok(Status::Trouble);
        }
    };
    if let Some(provider) = registry.get(kind) {
        match provider
            .descriptor()
            .describe_kind(req, CancellationToken::new())
            .await
        {
            Ok(d) => {
                let about = Provided {
                    id: provider.origin(),
                    preview: provider.preview(),
                    jobs,
                };
                render_description(out, &d, &about, as_json, warnings)?;
                return Ok(Status::Done);
            }
            Err(e) if provider.origin() != "built-in" => {
                let (message, hint) = bridge::undescribed(provider.origin(), kind, &e);
                let details = bridge::undescribed_details(&e);
                crate::output::message(err, "error", message, &details, &[hint])?;
                return Ok(Status::NoVerdict);
            }
            Err(e) => {
                return Err(io::Error::other(format!(
                    "could not read the built-in kind descriptor for {}: {e}\nhint: report this with the ob version",
                    visible(kind)
                )));
            }
        }
    }
    let unasked: Vec<_> = registry.unasked().into_iter().map(visible).collect();
    if !unasked.is_empty() {
        // The delegates that might support it, and why ob cannot say, in
        // the words of the warning about each (S4).
        let causes = registry.causes();
        let hints = if causes.iter().any(|cause| cause.next_step().is_some()) {
            Vec::new()
        } else {
            vec!["ob delegate list shows the registrations".to_owned()]
        };
        crate::output::message(
            err,
            "error",
            format_args!(
                "could not establish support for {}: {} {} could not be asked, {}",
                visible(kind),
                if unasked.len() == 1 {
                    "delegate"
                } else {
                    "delegates"
                },
                text::series(&unasked, "and"),
                causes
                    .into_iter()
                    .map(bridge::said)
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            &[],
            &hints,
        )?;
        Ok(Status::NoVerdict)
    } else {
        // A definite no is a report, as validate's and compat's are, and
        // not an error (S1, S13): the kind with nothing in its supports.
        // No verdict above is a failure to answer, so it prints none.
        if as_json {
            json::report(
                out,
                vec![
                    ("kind", Json::string(kind)),
                    ("supports", Json::Array(Vec::new())),
                ],
                warnings,
            )?;
        } else {
            writeln!(out, "{}\n\nSupports   none", visible(kind))?;
        }
        for close in crate::names::close_kinds(kind, registry.iter().map(Provider::kind)) {
            crate::output::diagnostic(
                err,
                "hint",
                format_args!("did you mean {}?", visible(close)),
            )?;
        }
        Ok(Status::No)
    }
}

/// What ob adds to a provider's description: whose it is, whether it is a
/// preview, and what ob would use for each job on the kind.
struct Provided<'a> {
    id: &'a str,
    preview: bool,
    jobs: &'a [Choice],
}
fn render_description(
    out: &mut impl Write,
    d: &KindDescription,
    about: &Provided<'_>,
    as_json: bool,
    warnings: &Warnings,
) -> io::Result<()> {
    let (id, preview) = (about.id, about.preview);
    if as_json {
        let mut text = b"{\n  \"formatVersion\": 1,\n".to_vec();
        for m in d.value().value().view().members().into_iter().flatten() {
            // The members ob adds are its own alone.
            if matches!(
                m.name.as_str().as_deref(),
                Some("formatVersion" | "provider" | "preview" | "jobs" | "warnings")
            ) {
                continue;
            }
            write!(text, "  {}: ", m.name.text())?;
            json_value(&mut text, m.value, 1)?;
            writeln!(text, ",")?;
        }
        write!(text, "  \"provider\": {}", json::quoted(id))?;
        if preview {
            write!(text, ",\n  \"preview\": true")?;
        }
        let jobs = Json::Array(about.jobs.iter().map(Choice::report).collect());
        write!(text, ",\n  \"jobs\": {}", json::member_text(&jobs, 1))?;
        crate::output::display(out, text, warnings)?;
        write!(out, "{}", json::closing(warnings))?;
    } else {
        show_description(out, d, id, preview)?;
        // Last, the job rule applied to the kind (ob delegate --help).
        writeln!(out)?;
        out.write_all(resolve::jobs_table(about.jobs).as_bytes())?;
    }
    Ok(())
}

// Keep exact numeric and string tokens in provider schemas and extensions.
// Deep values retain their original layout beyond the display indent bound.
fn json_value(w: &mut impl Write, v: JsonRef<'_>, depth: usize) -> io::Result<()> {
    if depth >= 32 {
        return write!(w, "{}", v.text());
    }
    let pad = "  ".repeat(depth);
    if let Some(ms) = v.members() {
        write!(w, "{{")?;
        for (i, m) in ms.enumerate() {
            if i > 0 {
                write!(w, ",")?;
            }
            write!(w, "\n{pad}  {}: ", m.name.text())?;
            json_value(w, m.value, depth + 1)?;
        }
        if v.members().is_some_and(|m| m.len() > 0) {
            write!(w, "\n{pad}")?;
        }
        write!(w, "}}")
    } else if let Some(es) = v.elements() {
        let block = v
            .elements()
            .into_iter()
            .flatten()
            .any(|e| e.elements().is_some() || e.members().is_some());
        write!(w, "[")?;
        for (i, e) in es.enumerate() {
            if i > 0 {
                write!(w, "{}", if block { "," } else { ", " })?;
            }
            if block {
                write!(w, "\n{pad}  ")?;
            }
            json_value(w, e, depth + 1)?;
        }
        if block {
            write!(w, "\n{pad}")?;
        }
        write!(w, "]")
    } else {
        write!(w, "{}", v.text())
    }
}

/// Fill lines to 76 columns. A line never ends on the first word of a new
/// clause or sentence: when only that word would fit after a `,`, `;`, `:`,
/// `.`, `!` or `?`, the line breaks at the punctuation instead.
fn wrap(w: &mut impl Write, label: &str, words: &str) -> io::Result<()> {
    const WIDTH: usize = 76;
    let indent = label.len();
    let mut line = label.to_owned();
    let mut words = words.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let used = line.chars().count() + 1 + word.chars().count();
        let lone = line.ends_with([',', ';', ':', '.', '!', '?'])
            && words
                .peek()
                .is_some_and(|next| used + 1 + next.chars().count() > WIDTH);
        if line.len() > indent && (used > WIDTH || lone) {
            writeln!(w, "{line}")?;
            line = " ".repeat(indent);
        }
        if line.len() > indent {
            line.push(' ');
        }
        line.push_str(word);
    }
    writeln!(w, "{line}")
}

/// The paragraphs of a description: runs of lines between blank lines,
/// each joined into one line.
fn paragraphs(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .split(|line| line.trim().is_empty())
        .filter(|lines| !lines.is_empty())
        .map(|lines| lines.join(" "))
        .collect::<Vec<_>>()
        .into_iter()
}

fn show_description(
    out: &mut impl Write,
    d: &KindDescription,
    id: &str,
    preview: bool,
) -> io::Result<()> {
    writeln!(
        out,
        "{} ({}{})",
        visible(&d.kind().as_str().unwrap_or_default()),
        origin(id),
        if preview { ", preview" } else { "" }
    )?;
    // A blank line in the description separates paragraphs, as the
    // built-in kind's input and output mapping does. Every line is indented
    // two spaces, the first too, so no line a delegate describes passes for
    // one of ob's, as in ob show (STYLE S9, choice 80).
    let description = d.description().as_str().unwrap_or_default().into_owned();
    for (i, paragraph) in paragraphs(&description).enumerate() {
        if i > 0 {
            writeln!(out)?;
        }
        wrap(out, "  ", &visible(&paragraph))?;
    }
    let supports = d
        .supports()
        .filter_map(|s| s.as_str().map(Cow::into_owned))
        .collect::<Vec<_>>();
    writeln!(out, "\nSupports   {}", labels(&supports, "none"))?;
    for (label, action) in [
        ("Check", d.check().map(|s| s.value().clone())),
        ("Pull", d.pull().map(|s| s.value().clone())),
        ("Invoke", d.invoke().map(|s| s.value().clone())),
    ] {
        if let Some(action) = action {
            let v = action.value();
            let description = v
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let executes = v.get("executes").and_then(|v| v.as_bool()) == Some(true);
            // What executes means (the Kind Descriptor): running something
            // the data names. Said so, a call that sends a request does not
            // read as contradicting "does not execute".
            wrap(
                out,
                &format!("{label:<11}"),
                &format!(
                    "{} ({})",
                    visible(&description),
                    if executes {
                        "executes what its data names"
                    } else {
                        "executes nothing on this machine"
                    }
                ),
            )?;
        }
    }
    show_schema(out, "Source data", d.source_data())?;
    show_schema(out, "Binding data", d.binding_data())
}

fn show_schema(out: &mut impl Write, label: &str, schema: Option<JsonValue>) -> io::Result<()> {
    let Some(s) = schema else {
        return writeln!(out, "\n{label}   none");
    };
    // Properties beside oneOf apply whichever alternative matches.
    let common = fields(s.view());
    let shared = !common.is_empty();
    let alternatives = s.get("oneOf").and_then(|v| v.elements());
    if alternatives.is_none() || shared {
        writeln!(out, "\n{label}")?;
        if common.is_empty() {
            writeln!(out, "  {}", visible(&s.text()))?;
        }
        for (name, description) in common {
            if description.is_empty() {
                writeln!(out, "  {name}")?;
            } else {
                writeln!(out, "  {name}   {description}")?;
            }
        }
    }
    if let Some(branches) = alternatives {
        let rows = branches
            .map(|b| {
                (
                    visible(
                        b.get("title")
                            .and_then(|t| t.as_str())
                            .as_deref()
                            .unwrap_or("Alternative"),
                    )
                    .into_owned(),
                    {
                        let fields = fields(b);
                        if fields.is_empty() {
                            visible(&b.text()).into_owned()
                        } else {
                            fields
                                .into_iter()
                                .map(|(name, _)| name)
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    },
                )
            })
            .collect::<Vec<_>>();
        let width = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
        if shared {
            writeln!(out, "\n  Also match exactly one of")?;
        } else {
            writeln!(out, "\n{label} (one of)")?;
        }
        for (title, shape) in rows {
            writeln!(out, "  {title:<width$}   {shape}")?;
        }
    }
    Ok(())
}

fn fields(v: JsonRef<'_>) -> Vec<(String, String)> {
    v.get("properties")
        .and_then(|p| p.members())
        .into_iter()
        .flatten()
        .map(|m| {
            let only_true = m.value.get("const").and_then(|v| v.as_bool()) == Some(true);
            let ty = m
                .value
                .get("format")
                .or_else(|| m.value.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or(Cow::Borrowed(if only_true { "true" } else { "JSON" }));
            (
                format!(
                    "{}: {}",
                    visible(&m.name.as_str().unwrap_or_default()),
                    visible(&ty)
                ),
                visible(
                    &m.value
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default(),
                )
                .into_owned(),
            )
        })
        .collect()
}

#[cfg(test)]
#[path = "../../tests/support/kind_delegates.rs"]
mod delegate_tests;

#[cfg(test)]
#[tokio::test]
async fn broken_descriptors_name_the_provider_and_correction() {
    use crate::install_fake::RefusingDescriptor;
    use openbindings_kind_description::KindSummary;
    use std::rc::Rc;
    let summary =
        KindSummary::from_json(JsonValue::parse(r#"{"kind":"bad\ud800","supports":[]}"#).unwrap())
            .unwrap();
    for (origin, entries, expected) in [
        (
            "built-in",
            None,
            "built-in kind descriptor for fixture.kind",
        ),
        (
            "d_test",
            Some(vec![summary]),
            "invalid advertised kind from d_test at /0/kind",
        ),
    ] {
        let mut registry = Registry::default();
        registry.register(Provider::new(
            "fixture.kind",
            origin,
            Rc::new(RefusingDescriptor(entries)),
        ));
        let error = list(
            &registry,
            false,
            &mut vec![],
            &mut vec![],
            &Warnings::default(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(error.contains(if origin == "built-in" {
            "\nhint: report this with the ob version"
        } else {
            "\nhint: return a Unicode kind name"
        }));
    }
}
