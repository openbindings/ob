use super::*;
use crate::documents::count;
use std::collections::HashSet;

pub(super) type Fields = Vec<(&'static str, Json)>;
pub(super) type Change = (String, Option<JsonValue>);
pub(super) struct Plan {
    pub doc: Document,
    patch: Vec<Json>,
    /// A source the plan renamed, as its pointers before and after.
    renamed: Option<(String, String)>,
}
impl Plan {
    pub fn new(doc: &Document) -> Self {
        Self {
            doc: doc.clone(),
            patch: Vec::new(),
            renamed: None,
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
        // Each value as written, every token kept, laid out at its depth in
        // the report (STYLE S12): the entry the document now holds, not the
        // value as the kind serialised it.
        for (op, path) in ops {
            let mut fields = vec![("op", Json::string(op)), ("path", Json::string(&path))];
            if op != "remove" {
                let written = self
                    .doc
                    .value()
                    .at(&path)
                    .ok_or_else(|| Error::refuse("cannot locate the written entry"))?;
                fields.push(("value", Json::Indented(written.to_owned())));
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
    fn rename(&mut self, old: &str, new: &str) -> Result<()> {
        // Edit has no rename operation. Use the SDK's exact token range so the
        // entry stays in place, including its data, punctuation and indentation.
        let member = self
            .doc
            .value()
            .get("sources")
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
            .find(|m| m.name.as_str() == Some(old))
            .ok_or_else(|| Error::usage("source to rename is missing"))?;
        let start = member.name.location().byte_offset;
        let end = start + member.name.text().len();
        let mut bytes = self.doc.as_bytes().to_vec();
        bytes.splice(start..end, json::quoted(new).bytes());
        self.doc = Document::parse_owned(bytes).map_err(|e| Error::refuse(e.to_string()))?;
        self.patch.push(Json::Object(vec![
            ("op", Json::string("move")),
            ("from", Json::string(label("sources", old))),
            ("path", Json::string(label("sources", new))),
        ]));
        self.renamed = Some((label("sources", old), label("sources", new)));
        Ok(())
    }
}

pub(super) struct Finish {
    pub fields: Fields,
    pub summary: String,
    pub forgotten: Vec<String>,
    /// A renamed source whose stored context moves with it: the old key and
    /// the new. The entry is the same source under a new key.
    pub moved: Option<(String, String)>,
    pub stored: Vec<(String, openbindings_context::Context)>,
    /// The summary is a report's closing line, printed by a dry run too
    /// (source pull), rather than an edit's, which a dry run leaves out.
    pub reported: bool,
    /// Next-step hints, printed after the summary of an edit that wrote.
    pub hints: Vec<String>,
}
impl Finish {
    pub fn new(fields: Fields, summary: String) -> Self {
        Self {
            fields,
            summary,
            forgotten: vec![],
            moved: None,
            stored: vec![],
            reported: false,
            hints: vec![],
        }
    }
}
pub(super) fn finish(
    loaded: &Loaded,
    m: &ArgMatches,
    plan: Plan,
    mut result: Finish,
    io: &mut Output,
) -> Result<()> {
    let changed = plan.changed();
    let dry = flag(m, "dry-run");
    let path = one(m, "obi");
    // Warnings follow the summary (STYLE S2): the guard's, about examples
    // the edit makes fail, and a dry run's, about context it would remove.
    let mut warnings = Vec::new();
    if changed {
        let mut guard = crate::documents::Guard::edit();
        if let Some((old, new)) = &plan.renamed {
            guard = guard.renamed(old.clone(), new.clone());
        }
        warnings = guard.check(loaded, &plan.doc)?;
    }
    if dry && path != "-" {
        // A dry run removes nothing, but says what the edit would remove.
        let mut would = false;
        for key in &result.forgotten {
            let source = loaded
                .validation
                .document()
                .and_then(|d| d.value().get("sources"))
                .and_then(|s| s.get(key));
            if let Some(source) = source
                && context::load(path, key, source)?.is_some()
            {
                would = true;
                warnings.push(format!(
                    "warning: the context stored for source {} would be removed; ob context show {} {} shows it",
                    text::visible(key),
                    hint_document(path),
                    text::shell(key)
                ));
            }
        }
        if would {
            result.fields.push(("contextRemoved", Json::Bool(true)));
        }
        // A context that moves with a renamed source is no loss, so the dry
        // run warns of nothing; its report says the context would move.
        if let Some((old, _)) = &result.moved
            && let Some(source) = loaded
                .validation
                .document()
                .and_then(|d| d.value().get("sources"))
                .and_then(|s| s.get(old))
            && context::load(path, old, source)?.is_some()
        {
            result.fields.push(("contextMoved", Json::Bool(true)));
        }
    }
    if !dry {
        if path == "-" {
            io.out().write_all(plan.doc.as_bytes())?;
        } else if changed || !result.stored.is_empty() {
            let old = loaded
                .validation
                .document()
                .ok_or_else(|| Error::usage("missing input document"))?;
            let committed = commit(path, old, &plan, &result)?;
            for (done, words, field) in [
                (
                    committed.removed,
                    "removed stored context",
                    "contextRemoved",
                ),
                (committed.moved, "moved stored context", "contextMoved"),
            ] {
                if done {
                    if !result.summary.is_empty() {
                        result.summary.push_str("; ");
                    }
                    result.summary.push_str(words);
                    result.fields.push((field, Json::Bool(true)));
                }
            }
        }
        if !result.summary.is_empty() {
            crate::output::summary(&mut io.err(), result.summary)?;
        }
    } else if result.reported && !result.summary.is_empty() {
        crate::output::summary(&mut io.err(), result.summary)?;
    } else if !changed && !result.summary.is_empty() {
        // A dry run that changes nothing says so (STYLE S10).
        crate::output::summary(&mut io.err(), "no change")?;
    }
    for line in warnings {
        writeln!(io.err(), "{line}")?;
    }
    if !dry {
        for hint in result.hints {
            crate::output::diagnostic(&mut io.err(), "hint", hint)?;
        }
    }
    if one(m, "format") == "json" {
        let report = json::edit_report(
            path,
            changed,
            !dry && changed,
            Json::Array(plan.patch),
            result.fields,
        );
        json::write(&mut io.out(), &report)?;
    } else if dry && changed {
        let old = std::str::from_utf8(&loaded.text)
            .map_err(|_| Error::usage("invalid UTF-8 document"))?;
        let new = std::str::from_utf8(plan.doc.as_bytes())
            .map_err(|_| Error::usage("invalid UTF-8 document"))?;
        let name = text::visible(obi::name(path));
        crate::storage::diff_to(&mut io.out(), &name, old, new)?;
    }
    Ok(())
}
fn commit(path: &str, old: &Document, plan: &Plan, result: &Finish) -> Result<context::Committed> {
    let _lock = crate::storage::lock_snapshot(path, old.as_bytes())?;
    context::commit(
        path,
        old,
        &plan.doc,
        context::Changes {
            forgotten: &result.forgotten,
            moved: result.moved.as_ref(),
            stored: &result.stored,
        },
        || {
            if plan.changed() {
                crate::storage::write(path, plan.doc.as_bytes(), true)?;
            }
            Ok(())
        },
    )
}

pub(super) fn simple(
    id: CommandId,
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    io: &mut Output,
) -> Result<Status> {
    let key = one(m, "key");
    entry(doc, m, key)?;
    let mut plan = Plan::new(doc);
    let bindings = names(doc, "bindings", "source", key);
    let result = if id == CommandId::SourceRename {
        rename(key, &bindings, m, &mut plan)?
    } else {
        remove(key, &bindings, m, &mut plan)?
    };
    finish(loaded, m, plan, result, io)?;
    Ok(Status::Done)
}
fn rename(old: &str, bindings: &[&str], m: &ArgMatches, plan: &mut Plan) -> Result<Finish> {
    let new = one(m, "new-key");
    if new == old {
        return Ok(Finish::new(
            vec![
                ("renamed", strings([] as [&str; 0])),
                ("updated", strings([] as [&str; 0])),
            ],
            "no change".into(),
        ));
    }
    if !openbindings::is_valid_name(new) {
        return Err(Error::refuse(format!(
            "{} breaks the name grammar (OBI-04); nothing was written",
            json::quoted(new)
        ))
        .hint(
            "a key starts with an ASCII letter, digit or underscore, then uses only letters, digits, underscores, dots or hyphens",
        ));
    }
    if plan
        .doc
        .value()
        .get("sources")
        .and_then(|v| v.get(new))
        .is_some()
    {
        return Err(Error::refuse(format!(
            "{} already names another source; nothing was written",
            text::visible(new)
        )));
    }
    plan.rename(old, new)?;
    let paths: Vec<_> = bindings
        .iter()
        .map(|k| format!("{}/source", label("bindings", k)))
        .collect();
    let value = string(new)?;
    plan.batch(
        paths
            .iter()
            .map(|p| (p.clone(), Some(value.clone())))
            .collect(),
    )?;
    let mut result = Finish::new(
        vec![
            ("renamed", strings([old, new])),
            ("updated", locations(&plan.doc, &paths)?),
        ],
        format!(
            "renamed source {} to {}; updated {}",
            text::visible(old),
            text::visible(new),
            count(bindings.len(), "binding")
        ),
    );
    // The entry is the same source under a new key, with the same kind and
    // data, so the context stored for it moves with it (ob context set).
    result.moved = Some((old.into(), new.into()));
    // A binding key is a name, not a reference, so one that spells the old
    // key keeps it, as ob operation rename says of an operation's.
    let stale: Vec<_> = bindings
        .iter()
        .copied()
        .filter(|k| k.contains(old))
        .collect();
    if !stale.is_empty() {
        let (verb, pronoun) = if stale.len() == 1 {
            ("says", "it")
        } else {
            ("say", "them")
        };
        let names: Vec<String> = stale
            .iter()
            .map(|k| text::visible(k).into_owned())
            .collect();
        result.hints.push(format!(
            "binding keys are names, so {} still {verb} {}; change {pronoun} in your editor or with ob patch",
            series(&names),
            text::visible(old)
        ));
    }
    Ok(result)
}
/// Items joined as a sentence lists them: `a`, `a and b`, `a, b and c`.
pub(super) fn series(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}
fn remove(key: &str, bindings: &[&str], m: &ArgMatches, plan: &mut Plan) -> Result<Finish> {
    let display = bindings
        .iter()
        .map(|k| text::visible(k))
        .collect::<Vec<_>>()
        .join(", ");
    let cascade = flag(m, "cascade");
    let entries: Vec<_> = bindings.iter().map(|k| label("bindings", k)).collect();
    if !cascade && !bindings.is_empty() {
        // The shape every remove refuses in (STYLE S4), with the command
        // that removes the bindings too.
        let named: Vec<_> = bindings
            .iter()
            .zip(&entries)
            .map(|(k, entry)| {
                format!(
                    "binding {} (at {}/source)",
                    text::visible(k),
                    text::visible(entry)
                )
            })
            .collect();
        let mut again = format!(
            "ob source remove {} {} --cascade",
            hint_document(one(m, "obi")),
            text::shell(key)
        );
        if flag(m, "dry-run") {
            again.push_str(" --dry-run");
        }
        if one(m, "format") == "json" {
            again.push_str(" -F json");
        }
        return Err(Error::refuse(crate::documents::still_named(
            &format!("source {}", text::visible(key)),
            &[("binding", bindings.len())],
            &named,
        ))
        .hint(format!("{again} removes them too")));
    }
    let removed = locations(&plan.doc, &entries)?;
    let mut edits: Vec<_> = entries.iter().map(|s| (s.clone(), None)).collect();
    edits.push((label("sources", key), None));
    plan.batch(edits)?;
    let mut summary = format!("removed source {}", text::visible(key));
    let mut fields = vec![("removed", strings([key]))];
    if cascade {
        fields.push(("cascaded", removed));
    }
    if !entries.is_empty() {
        summary.push_str(&format!(
            "; cascaded {}: {display}",
            count(entries.len(), "binding")
        ));
    }
    let mut result = Finish::new(fields, summary);
    result.forgotten.push(key.into());
    Ok(result)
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
