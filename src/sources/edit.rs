use super::*;
use std::collections::HashSet;

pub(super) type Fields = json::Members;
pub(super) type Change = (String, Option<JsonValue>);
pub(super) struct Plan {
    pub doc: Document,
    patch: Vec<Json>,
}
impl Plan {
    pub fn new(doc: &Document) -> Self {
        Self {
            doc: doc.clone(),
            patch: Vec::new(),
        }
    }
    pub fn changed(&self) -> bool {
        !self.patch.is_empty()
    }
    /// One batch, with RFC 6902 operations addressed against its input. The
    /// written values follow the document's layout (documents::write).
    pub fn batch(&mut self, changes: Vec<Change>) -> Result<()> {
        let mut edits = Vec::new();
        let mut ops = Vec::new();
        for (path, value) in changes {
            let previous = self.doc.value().at(&path);
            match value {
                Some(v) => {
                    if previous.is_some_and(|old| old.to_owned().semantic_eq(&v) == Some(true)) {
                        continue;
                    }
                    ops.push((
                        if previous.is_some() { "replace" } else { "add" },
                        path.clone(),
                    ));
                    edits.push((path, Some(v)));
                }
                None if previous.is_some() => {
                    ops.push(("remove", path.clone()));
                    edits.push((path, None));
                }
                None => continue,
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        self.doc = crate::documents::write(&self.doc, &edits)?;
        // Each value as written, every token kept, laid out as every report
        // lays out a value, from the column of the `value` member of a patch
        // operation (STYLE S12): the entry the document now holds, not the
        // value as the kind serialised it.
        const COLUMN: usize = "      \"value\": ".len();
        for (op, path) in ops {
            let mut fields = vec![("op", Json::string(op)), ("path", Json::string(&path))];
            if op != "remove" {
                let written = self
                    .doc
                    .value()
                    .at(&path)
                    .ok_or_else(|| Error::refuse("cannot locate the written entry"))?;
                fields.push((
                    "value",
                    crate::documents::report_value(written, COLUMN, false),
                ));
            }
            self.patch.push(Json::Object(fields));
        }
        Ok(())
    }
    pub fn ensure_maps(&mut self, maps: impl IntoIterator<Item = String>) -> Result<()> {
        let mut missing = Vec::new();
        let mut seen = HashSet::new();
        for map in maps {
            if self.doc.value().get(&map).is_none() && seen.insert(map.clone()) {
                missing.push((
                    format!("/{map}"),
                    Some(JsonValue::parse("{}").map_err(|e| Error::usage(e.to_string()))?),
                ));
            }
        }
        self.batch(missing)
    }
}

pub(super) struct Finish {
    pub fields: Fields,
    /// The summary, in the run's tense: what the edit did, or with
    /// --dry-run what it would do (R5, STYLE S7 and S10).
    pub summary: String,
    pub summary_details: Vec<String>,
    pub forgotten: Vec<String>,
    /// Binding proposals taken in this edit, for comparing advisory preflight.
    pub applied_bindings: HashSet<String>,
    pub stored: Vec<(String, openbindings_context::Context)>,
    /// The sources whose stored record the new entry keeps whole, its
    /// context and the choices stored for its operations.
    pub kept: Vec<String>,
    /// What the command warns of, after the guard.
    pub warnings: Vec<Warning>,
    /// Next-step hints, printed after the summary of an edit that wrote.
    pub hints: Vec<String>,
    /// How to keep the stored context the edit removes, or with --dry-run
    /// would remove, where an option keeps it: given beside that removal.
    pub keeps: Option<String>,
}
impl Finish {
    pub fn new(fields: Fields, summary: String) -> Self {
        Self {
            fields,
            summary,
            summary_details: vec![],
            forgotten: vec![],
            applied_bindings: HashSet::new(),
            stored: vec![],
            kept: vec![],
            warnings: vec![],
            hints: vec![],
            keeps: None,
        }
    }
}
/// Write the change `command` ("source add" or "pull") made, guarded as
/// every change to a document is, the guard's messages naming the command.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish(
    command: &'static str,
    loaded: &Loaded,
    m: &ArgMatches,
    plan: Plan,
    mut result: Finish,
    io: &mut Output,
    warnings: &Warnings,
    registry: &Registry,
) -> Result<()> {
    let changed = plan.changed();
    let check = flag(m, "check");
    let dry = preview(m);
    let path = one(m, "obi");
    // Warnings follow the summary (STYLE S2): the guard's, about examples
    // the change makes fail, a dry run's, about context it would remove, and
    // the command's own.
    let mut found = Vec::new();
    let mut advisory = Output::default();
    if changed {
        let guard = crate::documents::Guard::named(command);
        let (checked, conformant) = if crate::native::enabled(m) {
            // Explicit resource mode requires two conformant by-value snapshots.
            // Ordinary source add can also repair incomplete documents.
            let old =
                super::pull::draft_value(loaded.validation.document().expect("admitted draft"))?;
            let new = super::pull::draft_value(&plan.doc)?;
            let mut warnings = Vec::new();
            guard.examples(&old, (&new, &text::name(&loaded.name)), &mut warnings);
            (warnings, Some(new))
        } else {
            guard.check_validated(loaded, &plan.doc)?
        };
        if flag(m, "quiet") {
            return Ok(());
        }
        found = checked;
        super::refresh::report(
            loaded,
            (&plan.doc, conformant.as_ref()),
            m,
            &mut result,
            &mut advisory,
            registry,
        )?;
    }
    if flag(m, "quiet") {
        return Ok(());
    }
    let mut removed = false;
    let mut removal = Output::default();
    if dry && path != "-" {
        // A dry run removes nothing, but says what the edit would remove.
        let old = loaded
            .validation
            .document()
            .ok_or_else(|| Error::usage("missing input document"))?;
        let would = context::would_remove(path, old, &result.forgotten)?;
        removed = !would.is_empty();
        if removed {
            result.fields.push(("contextRemoved", Json::Bool(true)));
        }
        let keeps: Vec<String> = result.keeps.iter().cloned().collect();
        for warning in would {
            warnings.show_first(warning.hints(keeps.clone()), &mut removal.warnings())?;
        }
    }
    found.append(&mut result.warnings);
    if !dry {
        if path == "-" {
            crate::output::display(&mut io.out(), plan.doc.as_bytes(), warnings)?;
        } else if changed || !result.stored.is_empty() || !result.kept.is_empty() {
            let old = loaded
                .validation
                .document()
                .ok_or_else(|| Error::usage("missing input document"))?;
            let forgot = commit(path, old, &plan, &result)?;
            io.committed = true;
            let files = changed.then(|| text::name(path));
            io.done = crate::output::written(files.as_slice());
            if forgot {
                removed = true;
                if !result.summary.is_empty() {
                    result.summary.push_str("; ");
                }
                result.summary.push_str("removed stored context");
                result.fields.push(("contextRemoved", Json::Bool(true)));
            }
        }
    }
    for warning in found {
        warnings.add(warning);
    }
    let json = one(m, "format") == "json";
    if json {
        let report = json::edit_report(
            path,
            changed,
            !dry && changed,
            Json::Array(plan.patch),
            result.fields,
        );
        json::report(&mut io.out(), report, warnings)?;
    }
    if !removed {
        io.append(std::mem::take(&mut advisory));
    }
    let mut summary = if check && !json { io.out() } else { io.err() };
    if !result.summary.is_empty() {
        crate::output::summary(&mut summary, result.summary)?;
    }
    for detail in result.summary_details {
        crate::output::summary(&mut summary, detail)?;
    }
    if removed {
        io.append(removal);
        if !dry && let Some(keep) = result.keeps {
            crate::output::diagnostic(&mut io.err(), "hint", keep)?;
        }
        io.append(advisory);
    }
    if !json && changed && flag(m, "dry-run") {
        let before = loaded.validation.document().expect("a readable document");
        io.diff(obi::name(path).to_owned(), before.clone(), plan.doc);
        // Drawing the diff on a terminal can add a warning. Print it with
        // the other warnings, before the caller's hints.
        io.defer_warnings();
    } else {
        warnings.print(&mut io.warnings())?;
    }
    if !dry {
        for hint in result.hints {
            crate::output::diagnostic(&mut io.err(), "hint", hint)?;
        }
    }
    Ok(())
}
/// Write the plan and its context changes together; whether stored context
/// was removed. A document changed already is refused before the store is
/// touched; one changed since, when the plan publishes, as every edit is.
fn commit(path: &str, old: &Document, plan: &Plan, result: &Finish) -> Result<bool> {
    use crate::storage;
    let old_bytes = old.as_bytes();
    drop(storage::lock_snapshot(path, old_bytes)?);
    context::commit(
        path,
        old,
        &plan.doc,
        context::Changes {
            forgotten: &result.forgotten,
            stored: &result.stored,
            kept: &result.kept,
        },
        || {
            if plan.changed() {
                storage::replace(path, old_bytes, plan.doc.as_bytes())
            } else {
                storage::lock_snapshot(path, old_bytes).map(drop)
            }
        },
    )
}

/// Items joined as a sentence lists them: `a`, `a and b`, `a, b and c`.
pub(super) fn series(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}
/// Report locations, as every part edit reports them, of entries in `doc`.
pub(super) fn locations(doc: &Document, pointers: &[String]) -> Result<Json> {
    pointers
        .iter()
        .map(|at| {
            doc.value()
                .at(at)
                .map(|v| {
                    crate::validate::location(&crate::findings::Place::new(
                        doc.as_bytes(),
                        &v.location(),
                    ))
                })
                .ok_or_else(|| Error::refuse("cannot locate the edited entry"))
        })
        .collect::<Result<Vec<_>>>()
        .map(Json::Array)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::seam;
    use std::fs;

    /// A source edit publishes as every edit does: a save made while its new
    /// text is written is kept, and the edit refused (R5, STYLE S4).
    #[test]
    fn a_save_made_while_a_source_edit_is_written_is_kept_and_the_edit_refused() {
        const READ: &str = "{\"openbindings\":\"0.2.0\",\"operations\":{}}\n";
        for step in [seam::Step::Written, seam::Step::Compared] {
            for rename in [false, true] {
                let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
                let file = temp.path().join("doc.obi.json");
                let path = file.to_str().unwrap();
                fs::write(&file, READ).unwrap();
                let doc = Document::parse(READ).unwrap();
                let mut plan = Plan::new(&doc);
                let name = JsonValue::string("Edited").unwrap();
                plan.batch(vec![("/name".into(), Some(name))]).unwrap();
                let result = Finish::new(vec![], String::new());
                seam::at(step, seam::save(&file, b"saved", rename));
                let failure = commit(path, &doc, &plan, &result).unwrap_err();
                assert_eq!(failure.code, "ERR_DOCUMENT_CHANGED");
                assert_eq!(failure.status, Status::Refused);
                assert_eq!(fs::read(&file).unwrap(), b"saved");
                assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
            }
        }
    }
}
