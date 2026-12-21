//! The kept and keptSchemas fields of a source's x-ob-pull, which earlier
//! builds wrote for --keep, are opaque author data now. ob reads no digest
//! in them and never takes one as a verdict, but a plain --apply refuses to
//! change what they name, or what that relies on, unless each such proposal
//! is named. Writes elsewhere go ahead, whichever source carries the fields.
use super::*;
use proposal::overlaps;

/// The record behind a guarded entry: the source holding it, its field,
/// and the entry it names, or none for a field ob cannot read as names.
/// Its words are made only for a proposal it stops.
struct Why<'d> {
    source: &'d str,
    field: &'static str,
    name: Option<Cow<'d, str>>,
}
impl Why<'_> {
    fn say(&self) -> String {
        let shown = text::visible(self.source);
        let field = self.field;
        let (map, noun) = if field == "kept" {
            ("bindings", "binding")
        } else {
            ("schemas", "schema")
        };
        match &self.name {
            Some(name) => format!(
                "{map}/{}, which source {shown}'s x-ob-pull {field} names",
                text::visible(name)
            ),
            None => format!(
                "what source {shown}'s x-ob-pull {field} may name, which is not an object of {noun} names"
            ),
        }
    }
}

#[derive(Default)]
struct Records<'d> {
    whys: Vec<Why<'d>>,
    /// What records name, as pointers into the document as the command read
    /// it, each with its record in `whys`.
    roots: Vec<(String, usize)>,
    /// The sources with a field ob cannot read as entry names.
    unreadable: BTreeMap<&'d str, usize>,
}

impl<'d> Records<'d> {
    /// Every source's records in `doc`. `report` gives the report of a
    /// source this run pulled, which alone says what its bindings' data
    /// refers to; without one, ob presumes no reference.
    fn read<'r>(doc: &'d Document, report: impl Fn(&str) -> Option<&'r PullReport>) -> Self {
        let mut records = Self::default();
        for (key, source) in entries(doc.value().view(), "sources") {
            let Some(settings) = source.get(PULL_SETTINGS) else {
                continue;
            };
            for field in ["kept", "keptSchemas"] {
                let Some(record) = settings.get(field) else {
                    continue;
                };
                let names: Option<BTreeSet<String>> = record.members().and_then(|members| {
                    members
                        .map(|m| m.name.as_str().map(Cow::into_owned))
                        .collect()
                });
                // Any entry of the kind it held may be what it names.
                let unread = names.is_none().then(|| {
                    let why = records.why(key, field, None);
                    records.unreadable.entry(key).or_insert(why);
                    why
                });
                if field == "keptSchemas" {
                    if let Some(why) = unread {
                        records.roots.push(("/schemas".into(), why));
                    }
                    let schemas = doc.value().get("schemas");
                    for name in names.into_iter().flatten() {
                        if schemas.and_then(|s| s.get(&name)).is_some() {
                            let at = label("schemas", &name);
                            let why = records.why(key, field, Some(Cow::Owned(name)));
                            records.roots.push((at, why));
                        }
                    }
                    continue;
                }
                // A keep was of a binding through its own source, which
                // relies on its entry and its operation.
                let mut kept = BTreeMap::new();
                for (binding, operation) in binding_operations(doc, key) {
                    let why = match (unread, &names) {
                        (Some(why), _) => why,
                        (None, Some(names)) if names.contains(binding) => {
                            records.why(key, field, Some(Cow::Borrowed(binding)))
                        }
                        _ => continue,
                    };
                    records.roots.push((label("bindings", binding), why));
                    records.roots.push((label("operations", &operation), why));
                    kept.insert(binding, why);
                }
                // And on what its data refers to, read as SourceBindings::new
                // reads the labels.
                let Some(report) = report(key).filter(|_| !kept.is_empty()) else {
                    continue;
                };
                for entry in report.existing().into_iter().flatten() {
                    let ("bindings", binding) = proposal::target(&entry) else {
                        continue;
                    };
                    let Some(&why) = kept.get(binding.as_str()) else {
                        continue;
                    };
                    for reference in entry.references().into_iter().flatten() {
                        records.roots.push((format!("/{}", word(reference)), why));
                    }
                }
            }
        }
        records
    }

    fn why(&mut self, source: &'d str, field: &'static str, name: Option<Cow<'d, str>>) -> usize {
        self.whys.push(Why {
            source,
            field,
            name,
        });
        self.whys.len() - 1
    }

    fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.unreadable.is_empty()
    }

    /// What a record names that the proposal `label` of `source` changes:
    /// by its identity, or by a write that changes the value `plan` holds,
    /// at a root or through what refers to it in either graph.
    fn reaches(
        &self,
        source: &str,
        label: &str,
        writes: &[edit::Change],
        plan: &Document,
        graphs: [&Reach; 2],
    ) -> Option<String> {
        let found = self.unreadable.get(source).copied().or_else(|| {
            let (map, key) = label.split_once('/')?;
            let identity = super::label(map, key);
            let named = self
                .roots
                .iter()
                .find(|(root, _)| overlaps(root, &identity));
            named.map(|(_, why)| *why).or_else(|| {
                writes
                    .iter()
                    .filter(|(path, value)| {
                        !context::same(plan.value().at(path), value.as_ref().map(JsonValue::view))
                    })
                    .find_map(|(path, _)| graphs.iter().find_map(|g| g.reached(path, &self.roots)))
                    .copied()
            })
        });
        found.map(|why| self.whys[why].say())
    }
}

/// Find each proposal a plain --apply would take without its being named
/// that changes what a legacy record names or relies on, read in the
/// document as the command read it (`doc`), as planned so far (`plan`), and
/// as the bulk plan would leave it. With a plain --apply, refuse the whole
/// run before anything is written; otherwise mark them for the report's
/// hints. Nothing here changes which proposals a run selects. The bulk plan
/// is hypothetical: `room` bounds it without charging the run's budget.
pub(super) fn guard(
    rows: &mut [Row],
    doc: &Document,
    plan: &Document,
    original: &ConformantDocument,
    graph: &Reach,
    m: &ArgMatches,
    mut room: usize,
) -> Result<()> {
    let records = {
        let reports: BTreeMap<&str, &PullReport> = (rows.iter())
            .filter_map(|row| Some((row.key.as_str(), &row.pulled.as_ref()?.report)))
            .collect();
        Records::read(doc, |key| reports.get(key).copied())
    };
    if records.is_empty() {
        return Ok(());
    }
    let flags = many(m, "apply");
    let mut bulk = flags.clone();
    bulk.push("");
    let candidates: Vec<(usize, usize)> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((i, row.pulled.as_ref()?)))
        .flat_map(|(i, p)| {
            p.proposals
                .iter()
                .enumerate()
                .filter(|(_, q)| q.selected(&bulk) && !flags.contains(&q.label.as_str()))
                .map(move |(j, _)| (i, j))
        })
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    // An addition can resolve a reference a record's entry holds.
    let after = (|| -> Result<Reach> {
        let mut prospective = Plan::new(plan);
        for p in rows.iter().filter_map(|row| row.pulled.as_ref()) {
            prospective.doc = p.additions.read_into(&prospective.doc);
            for q in p.proposals.iter().filter(|q| q.selected(&bulk)) {
                prospective.batch(q.carry(original)?.0)?;
            }
        }
        reserve(&mut room, prospective.doc.as_bytes().len())?;
        Reach::of(&prospective.doc)
    })();
    let untraced = |e: &Error| {
        format!(
            "what legacy x-ob-pull records name, which ob cannot trace after the bulk edits: {}",
            e.message
        )
    };
    let mut linked = Vec::new();
    for (i, j) in candidates {
        let row = &rows[i];
        let q = &row
            .pulled
            .as_ref()
            .expect("a candidate was pulled")
            .proposals[j];
        let why = match (after.as_ref(), q.carry(original).as_ref()) {
            (Ok(after), Ok((writes, _))) => {
                records.reaches(&row.key, &q.label, writes, plan, [graph, after])
            }
            (Err(e), _) | (_, Err(e)) => records
                .reaches(&row.key, &q.label, &[], plan, [graph, graph])
                .or_else(|| Some(untraced(e))),
        };
        if let Some(why) = why {
            linked.push((i, j, why));
        }
    }
    if flags.contains(&"") && !linked.is_empty() {
        let named: Vec<_> = linked
            .iter()
            .map(|(i, j, why)| {
                let row = &rows[*i];
                let q = &row.pulled.as_ref().expect("pulled").proposals[*j];
                (row.key.clone(), q.label.clone(), why.clone())
            })
            .collect();
        return Err(refusal(&named, &offers(m)));
    }
    for (i, j, why) in linked {
        if let Some(p) = rows[i].pulled.as_mut() {
            p.proposals[j].legacy = Some(why);
        }
    }
    Ok(())
}

/// The refusal of a plain --apply: each proposal it would take that changes
/// what a legacy record names, by source, and how to accept each one by
/// name. `check` is the command that reviews them.
fn refusal(linked: &[(String, String, String)], check: &str) -> Error {
    let mut error = Error::refuse(
        "plain --apply would change entries that legacy x-ob-pull records name or rely on, so nothing was written",
    );
    // None once an entry cannot be named, which keeps plain --apply refused.
    let mut options = Some(Vec::new());
    for (source, entry, why) in linked {
        error = error.detail(format!(
            "{} of source {} reaches {why}",
            text::visible(entry),
            text::visible(source)
        ));
        let option = apply_option(entry);
        if option.is_none() {
            error = error.hint(format!(
                "review {} in your editor because a name contains a NUL",
                text::visible(entry)
            ));
        }
        options = options.zip(option).map(|(mut options, option)| {
            if !options.contains(&option) {
                options.push(option);
            }
            options
        });
    }
    error = error.hint(format!("{check} shows each of these proposals"));
    match options {
        Some(options) if !options.is_empty() => error.hint(format!(
            "to accept them with the other proposals, add {} to this command. To take only the entries you accept, use --apply=<entry> without plain --apply",
            options.join(" ")
        )),
        Some(_) => error,
        None => error.hint(
            "no --apply=<entry> can name an entry that contains a NUL, so plain --apply refuses while it remains. To take the others you accept, use --apply=<entry> without plain --apply",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(json: &str) -> PullReport {
        PullReport::from_json(JsonValue::parse(json).unwrap()).unwrap()
    }
    fn write(path: &str, value: &str) -> edit::Change {
        (path.into(), Some(JsonValue::parse(value).unwrap()))
    }

    const DOC: &str = r##"{"openbindings":"0.2.0",
        "operations":{"read":{"output":{"$ref":"#/schemas/S"}},"free":{"output":{"$ref":"#/schemas/U"}},
            "own":{"input":{"type":"object"}}},
        "schemas":{"S":{"type":"string"},"U":{"type":"string"},"P":{"$ref":"#/schemas/R"},
            "R":{"type":"integer"},"D":{"type":"boolean"}},
        "sources":{"k":{"kind":"test@1","x-ob-pull":{"prefix":"k.","kept":{"b":"sha256:old","stray":"old"},
            "keptSchemas":{"P":7,"Absent":"old"},"x-author":true}},"a":{"kind":"test@1"}},
        "bindings":{"b":{"operation":"read","source":"k"},"x":{"operation":"read","source":"a"},
            "y":{"operation":"free","source":"a"},"stray":{"operation":"free","source":"a"},
            "z":{"operation":"own","source":"a"}}}"##;

    #[test]
    fn records_guard_what_they_name_and_rely_on_and_nothing_else() {
        let doc = Document::parse(DOC).unwrap();
        let k = report(
            r#"{"added":[],"exhaustive":true,"existing":[
            {"binding":"b","status":"current","references":["schemas/D","schemas/T~1x"]}]}"#,
        );
        let records = Records::read(&doc, |key| (key == "k").then_some(&k));
        let graph = Reach::of(&doc).unwrap();
        let reaches = |label: &str, writes: &[edit::Change]| {
            records.reaches("a", label, writes, &doc, [&graph, &graph])
        };
        // Identities, whatever the digest holds.
        assert!(
            reaches("bindings/b", &[])
                .unwrap()
                .contains("bindings/b, which source k")
        );
        assert!(
            reaches("schemas/P", &[])
                .unwrap()
                .contains("keptSchemas names")
        );
        // A binding proposal that changes the operation a kept binding realizes.
        let shared = reaches("bindings/x", &[write("/operations/read/output", "true")]);
        assert!(shared.unwrap().contains("bindings/b"));
        // Through a schema the operation reaches, one a kept schema reaches,
        // and one the kept binding's data refers to.
        for schema in ["S", "R", "D"] {
            let at = format!("/schemas/{schema}");
            assert!(reaches(&format!("schemas/{schema}"), &[write(&at, "true")]).is_some());
        }
        // A reported label is the pointer it spells, not escaped again.
        assert!(reaches("schemas/other", &[write("/schemas/T~1x", "true")]).is_some());
        assert_eq!(
            reaches("schemas/other", &[write("/schemas/T~01x", "true")]),
            None
        );
        // Verifiably unrelated: another schema, other bindings' data, a record
        // naming a binding of another source or an absent schema, and a write
        // that leaves the value as it is.
        assert_eq!(reaches("schemas/U", &[write("/schemas/U", "true")]), None);
        assert_eq!(
            reaches("bindings/y", &[write("/bindings/y/data", "1")]),
            None
        );
        assert_eq!(
            reaches("bindings/stray", &[write("/bindings/stray/data", "1")]),
            None
        );
        assert_eq!(reaches("schemas/Absent", &[]), None);
        let same = write("/operations/read/output", r##"{"$ref":"#/schemas/S"}"##);
        assert_eq!(reaches("bindings/x", &[same]), None);
    }

    #[test]
    fn unpulled_sources_guard_their_links_and_unreadable_records_are_doubted() {
        let doc = Document::parse(DOC).unwrap();
        let graph = Reach::of(&doc).unwrap();
        // Source k is not pulled: its kept binding still guards its entry, its
        // operation and what that reaches, but its opaque data is presumed to
        // refer to nothing, so independent writes go ahead.
        let unpulled = Records::read(&doc, |_| None);
        let reaches = |label: &str, writes: &[edit::Change]| {
            unpulled.reaches("a", label, writes, &doc, [&graph, &graph])
        };
        assert!(reaches("bindings/b", &[]).is_some());
        assert!(reaches("schemas/S", &[write("/schemas/S", "true")]).is_some());
        let other = [write("/operations/free/output", "true")];
        assert_eq!(reaches("bindings/y", &other), None);
        assert_eq!(reaches("schemas/U", &[write("/schemas/U", "true")]), None);
        assert_eq!(reaches("schemas/D", &[write("/schemas/D", "true")]), None);
        let data = [write("/bindings/y/data", "1")];
        assert_eq!(reaches("bindings/y", &data), None);

        let mut value: serde_json::Value = serde_json::from_str(DOC).unwrap();
        value["sources"]["a"]["x-ob-pull"] = serde_json::json!({"kept":["z"]});
        let text = value.to_string();
        let malformed = Document::parse(text.as_str()).unwrap();
        let records = Records::read(&malformed, |_| None);
        // Every proposal of the source that holds it, and what its bindings rely on.
        let own = records.reaches("a", "bindings/y", &data, &malformed, [&graph, &graph]);
        assert!(own.unwrap().contains("is not an object of binding names"));
        let input = [write("/operations/own/input", "true")];
        assert!(
            records
                .reaches("k", "bindings/q", &input, &malformed, [&graph, &graph])
                .is_some()
        );

        value["sources"]["k"]["x-ob-pull"] =
            serde_json::json!({"kept":{},"keptSchemas":{},"prefix":"k."});
        value["sources"]["a"]["x-ob-pull"] = serde_json::json!({"keptSchemas":{}});
        let text = value.to_string();
        let empty = Document::parse(text.as_str()).unwrap();
        assert!(Records::read(&empty, |_| None).is_empty());
    }

    #[test]
    fn the_refusal_names_each_entry_and_its_own_apply() {
        let kept = "bindings/b, which source k's x-ob-pull kept names";
        let linked: [(String, String, String); 3] = [
            ("a".into(), "schemas/S".into(), kept.into()),
            ("b".into(), "schemas/S".into(), kept.into()),
            (
                "a".into(),
                "bindings/customer's notes".into(),
                "schemas/P".into(),
            ),
        ];
        let error = refusal(&linked, "ob source pull doc --check");
        assert_eq!(error.status, Status::Refused);
        assert!(error.message.contains("legacy x-ob-pull"));
        assert!(error.message.ends_with("so nothing was written"));
        assert_eq!(
            error.details[0],
            format!("schemas/S of source a reaches {kept}")
        );
        assert_eq!(error.details.len(), 3);
        assert_eq!(
            error.hints[0],
            "ob source pull doc --check shows each of these proposals"
        );
        let options = [
            apply_option("schemas/S").unwrap(),
            apply_option("bindings/customer's notes").unwrap(),
        ];
        let accept = &error.hints[1];
        assert!(
            accept.contains(&format!("add {} to this command", options.join(" "))),
            "{accept}"
        );
        assert!(accept.contains("use --apply=<entry> without plain --apply"));
        // An entry no argument can name keeps plain --apply refused.
        let entry = ("a".to_owned(), "bindings/a\0b".to_owned(), "x".to_owned());
        let nul = refusal(&[linked[0].clone(), entry], "check");
        assert!(nul.hints[0].contains("in your editor"));
        assert_eq!(nul.hints.len(), 3);
        assert!(!nul.hints[2].contains("add "), "{}", nul.hints[2]);
        assert!(nul.hints[2].contains("use --apply=<entry> without plain --apply"));
    }
}
