//! Reports of --native keep rule evidence separate from optional instance checks.
use super::*;
use crate::native::{self, Chains, Inputs};
use crate::run::Run;
use openbindings::native_references::{Assessment, Entry};

pub(super) fn run(m: &ArgMatches, paths: &[String], output: &mut Output<'_>) -> io::Result<Status> {
    let from = output.warnings.run();
    let inputs = Inputs::read(m, false, from).and_then(|i| Ok((i, Inputs::schemas(m, from)?)));
    let mut status = Status::Done;
    for path in paths {
        let checked = match &inputs {
            Ok((inputs, schemas)) => match inputs.assess(path, from) {
                Ok((a, _)) => document(path, m, &a, schemas, output)?,
                Err(e) => output.problem(native::first(path), &e)?,
            },
            Err(e) => output.problem(native::first(path), e)?,
        };
        status = status.and(checked);
    }
    Ok(status)
}

fn document(
    path: &str,
    m: &ArgMatches,
    a: &Assessment,
    schemas: &openbindings::ExternalSchemas,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    let report = a.report();
    let mut entry = native::first(path);
    let chains = Chains::collect(a);
    let conclusion = native::conclusion(report.conclusion);
    let label = obi::label(path);
    for line in chains.lines {
        output.line(&format!("{label}: {line}"))?;
    }
    for f in &report.findings {
        output.line(&format!("{label}: {}", native::finding(f)))?;
    }
    if chains.truncated || report.findings_truncated {
        output.line("Additional diagnostics omitted")?;
    }
    output.line(&format!(
        "{label}: {conclusion} (native references{}{})",
        if report.complete { "" } else { ", incomplete" },
        if report.contradiction {
            ", contradiction"
        } else {
            ""
        }
    ))?;
    if output.report.is_some() {
        let findings = report.findings.iter().map(|f| {
            let mut fields = vec![
                ("status", Json::string(evidence(f.status))),
                ("code", Json::string(f.code)),
                ("message", Json::string(&f.message)),
            ];
            if let Some(rule) = f.rule {
                fields.push(("rule", Json::string(rule)))
            }
            if let Some(uri) = &f.uri {
                fields.push(("uri", Json::string(uri)))
            }
            if let Some(at) = &f.location {
                fields.push(("location", native::location(at)))
            }
            Json::Object(fields)
        });
        entry.extend([
            ("conclusion", Json::string(conclusion)),
            ("complete", Json::Bool(report.complete)),
            ("contradiction", Json::Bool(report.contradiction)),
            (
                "rules",
                Json::Object(
                    report
                        .rules
                        .iter()
                        .map(|(k, v)| (*k, Json::string(evidence(*v))))
                        .collect(),
                ),
            ),
            ("findings", Json::Array(findings.collect())),
            ("findingsTruncated", Json::Bool(report.findings_truncated)),
            ("chains", Json::Array(chains.rows)),
            ("chainsTruncated", Json::Bool(chains.truncated)),
        ]);
    }
    let examples = m.get_flag("examples");
    let name = m.get_one::<String>("operation");
    let status = match a.conformant() {
        Some(proof) if examples || name.is_some() => {
            let checked = match instances(path, m, &proof, schemas, output.warnings.run()) {
                Ok(checked) => checked,
                Err(problem) => return output.problem(entry, &problem),
            };
            // Never pad every row to the length of an unrelated resource URI.
            if output.report.is_some() {
                entry.push((
                    if examples { "examples" } else { "results" },
                    results(checked.iter()),
                ));
            } else if !output.quiet {
                for check in &checked {
                    print(output, [check], check.width + 3, None)?;
                }
            }
            checked
                .iter()
                .map(|c| match c.outcome {
                    Outcome::Satisfies => Status::Done,
                    Outcome::NoSchema if examples => Status::Done,
                    Outcome::Fails { .. } => Status::No,
                    _ => Status::NoVerdict,
                })
                .fold(Status::Done, Status::and)
        }
        Some(_) => Status::Done,
        None if report.conclusion == Conformance::Undetermined => Status::NoVerdict,
        None if name.is_some() && !examples => Status::Refused,
        None => Status::No,
    };
    output.entry(|| Json::Object(entry))?;
    Ok(status)
}

fn instances(
    path: &str,
    m: &ArgMatches,
    proof: &ConformantDocument,
    schemas: &openbindings::ExternalSchemas,
    from: &Run,
) -> Result<Vec<Checked>, Problem> {
    let examples = m.get_flag("examples");
    let ops = match m.get_one::<String>("operation") {
        Some(name) => vec![identified(proof, name, path)?],
        None => in_order(proof),
    };
    // Every value given is read first: they share one limit on the work.
    let mut given = [("input", Vec::new()), ("output", Vec::new())];
    if !examples {
        for (side, values) in &mut given {
            let args = strings(m, side);
            for (n, arg) in args.iter().enumerate() {
                let position = values::position(n, args.len());
                let items =
                    values::read(arg, &format!("--{side}"), position, from).map_err(|e| {
                        Problem::new(Status::Trouble, "ERR_INPUT_UNREADABLE", e.message)
                    })?;
                values.extend(items);
            }
        }
    }
    let count = if examples {
        ob_validate::verdict::example_values(&ops)
    } else {
        given.iter().map(|(_, values)| values.len()).sum()
    };
    let mut checked = Vec::new();
    for op in ops {
        let values = if examples {
            examples_in_order(&op)
        } else {
            Vec::new()
        };
        for (side, given) in &given {
            let side = *side;
            let schema = if side == "input" {
                op.input()
            } else {
                op.output()
            };
            if (examples && values.is_empty()) || (!examples && !m.contains_id(side)) {
                continue;
            }
            let prepared = Side::with_resources(schema.clone(), schemas, count);
            let mut check = |value: &openbindings::JsonValue, key: Option<&str>, index: usize| {
                let mut members = vec![
                    ("operation", Json::string(op.key())),
                    ("side", Json::string(side)),
                ];
                let mut label = format!("{} {side}", op.key());
                if let Some(key) = key {
                    members.push(("example", Json::string(key)));
                    label.push_str(&format!(" example {key}"));
                    if let Some((uri, _)) = proof
                        .native_chain(Entry::Example(op.key(), key))
                        .and_then(|p| p.sites().last())
                    {
                        members.push(("valueOrigin", origin(uri, value.location())));
                        label.push_str(&format!(" in {}", uri.unwrap_or("<consumer>")));
                    }
                } else {
                    members.push(("index", Json::Number(index)));
                    label.push_str(&format!(" {}", index + 1));
                }
                if let Some(schema) = &schema {
                    members.push((
                        "schemaOrigin",
                        origin(schema.native_uri(), schema.json().location()),
                    ));
                }
                let label = text::visible(&label).into_owned();
                checked.push(Checked {
                    side,
                    members,
                    width: label.chars().count(),
                    label,
                    outcome: prepared.check(value, proof),
                });
            };
            if examples {
                for ex in &values {
                    if let Some(value) = if side == "input" {
                        ex.input()
                    } else {
                        ex.output()
                    } {
                        check(&value, Some(ex.key()), 0);
                    }
                }
            } else {
                for (index, value) in given.iter().enumerate() {
                    check(value, None, index);
                }
            }
        }
    }

    Ok(checked)
}

fn origin(uri: Option<&str>, location: openbindings::SourceLocation) -> Json {
    let mut fields = vec![("location", native::location(&location))];
    if let Some(uri) = uri {
        fields.push(("uri", Json::string(uri)))
    }
    Json::Object(fields)
}
