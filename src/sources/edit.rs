use super::*;
use crate::values::{Outcome, Side};
use openbindings::{ConformantDocument, Edit, Example};
use std::{collections::HashSet, fs, path::Path};
use tempfile::NamedTempFile;

pub(super) type Fields = Vec<(&'static str, Json)>;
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
    /// One SDK batch, with RFC 6902 operations addressed against its input.
    pub fn batch(&mut self, changes: Vec<Change>) -> Result<()> {
        let mut edits = Vec::new();
        let mut patch = Vec::new();
        for (path, value) in changes {
            let previous = self.doc.value().at(&path);
            let mut fields = Vec::new();
            match value {
                Some(v) => {
                    if previous.is_some_and(|old| old.to_owned().semantic_eq(&v) == Some(true)) {
                        continue;
                    }
                    fields.push((
                        "op",
                        Json::string(if previous.is_some() { "replace" } else { "add" }),
                    ));
                    fields.push(("path", Json::string(&path)));
                    edits.push(Edit::set_at(&path, v.clone()));
                    fields.push(("value", Json::Exact(v)));
                }
                None if previous.is_some() => {
                    fields.push(("op", Json::string("remove")));
                    fields.push(("path", Json::string(&path)));
                    edits.push(Edit::remove_at(path.as_str()));
                }
                None => continue,
            }
            patch.push(Json::Object(fields));
        }
        if edits.is_empty() {
            return Ok(());
        }
        self.doc = self
            .doc
            .edit(&edits)
            .map_err(|e| Error::refuse(format!("cannot apply source edits: {e}")))?;
        self.patch.extend(patch);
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
        Ok(())
    }
}

pub(super) struct Finish {
    pub fields: Fields,
    pub summary: String,
    pub forgotten: Vec<String>,
    pub stored: Vec<(String, openbindings_context::Context)>,
}
impl Finish {
    pub fn new(fields: Fields, summary: String) -> Self {
        Self {
            fields,
            summary,
            forgotten: vec![],
            stored: vec![],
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
    if changed {
        guard(loaded, &plan.doc, io)?;
    }
    if !dry {
        if path == "-" {
            io.out.extend_from_slice(plan.doc.as_bytes());
        } else if changed || !result.stored.is_empty() {
            let old = loaded
                .validation
                .document()
                .ok_or_else(|| Error::usage("missing input document"))?;
            if commit(path, old, &plan, &result)? {
                if !result.summary.is_empty() {
                    result.summary.push_str("; ");
                }
                result.summary.push_str("removed stored context");
                result.fields.push(("contextRemoved", Json::Bool(true)));
            }
        }
        if !result.summary.is_empty() {
            writeln!(io.err, "{}", result.summary)?;
        }
    }
    if one(m, "format") == "json" {
        let mut fields = vec![
            ("formatVersion", Json::Number(1)),
            ("document", Json::string(path)),
            (
                "change",
                Json::string(if changed { "changed" } else { "no-change" }),
            ),
            ("applied", Json::Bool(!dry)),
            ("patch", Json::Array(plan.patch)),
        ];
        fields.extend(result.fields);
        json::write(&mut io.out, &Json::Object(fields))?;
    } else if dry && changed {
        let old = std::str::from_utf8(&loaded.text)
            .map_err(|_| Error::usage("invalid UTF-8 document"))?;
        let new = std::str::from_utf8(plan.doc.as_bytes())
            .map_err(|_| Error::usage("invalid UTF-8 document"))?;
        let name = text::visible(obi::name(path));
        let diff = similar::TextDiff::from_lines(old, new);
        write!(
            io.out,
            "{}",
            diff.unified_diff()
                .header(&format!("a/{name}"), &format!("b/{name}"))
        )?;
    }
    Ok(())
}
fn commit(path: &str, old: &Document, plan: &Plan, result: &Finish) -> Result<bool> {
    let target = fs::canonicalize(path)?;
    if !fs::metadata(&target)?.is_file() {
        return Err(Error::usage(
            "in-place edits require a regular file; use - to filter standard input",
        ));
    }
    let original = fs::File::open(&target)?;
    original.lock()?;
    if fs::metadata(&target)?.len() != old.as_bytes().len() as u64
        || !unchanged_file(&target, old.as_bytes())?
    {
        return Err(Error::refuse(
            "the document changed while the command was running; run it again",
        ));
    }
    let mut changes = Vec::new();
    for key in &result.forgotten {
        if let Some(source) = old.value().get("sources").and_then(|s| s.get(key))
            && let Some(change) = context::Change::forget(path, key, source)?
        {
            changes.push(change);
        }
    }
    let removed = !changes.is_empty();
    for (key, ctx) in &result.stored {
        if let Some(source) = plan.doc.value().get("sources").and_then(|s| s.get(key))
            && let Some(change) = context::Change::store(path, key, source, ctx)?
        {
            changes.push(change);
        }
    }
    let temp = if plan.changed() {
        let mut temp = NamedTempFile::new_in(target.parent().unwrap_or(Path::new(".")))?;
        temp.write_all(plan.doc.as_bytes())?;
        temp.as_file()
            .set_permissions(original.metadata()?.permissions())?;
        temp.as_file().sync_all()?;
        Some(temp)
    } else {
        None
    };
    context::commit(&changes, || {
        if let Some(temp) = temp {
            temp.persist(target).map_err(|e| Error::from(e.error))?;
        }
        Ok(())
    })?;
    Ok(removed)
}

fn unchanged_file(path: &Path, old: &[u8]) -> io::Result<bool> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut buffer = [0u8; 8192];
    for expected in old.chunks(buffer.len()) {
        let read = &mut buffer[..expected.len()];
        match file.read_exact(read) {
            Ok(()) if read == expected => {}
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(file.read(&mut buffer[..1])? == 0)
}

fn guard(loaded: &Loaded, doc: &Document, io: &mut Output) -> Result<()> {
    let validation = doc.validate().map_err(|e| Error::refuse(e.to_string()))?;
    let edited = Loaded {
        name: loaded.name.clone(),
        text: doc.as_bytes().into(),
        validation,
    };
    let before = loaded.validation.report();
    let after = edited.validation.report();
    let shown = findings::shown(&edited);
    let broken: Vec<_> = after
        .evidence
        .iter()
        .filter(|(rule, e)| {
            **e == Evidence::Violated && before.evidence.get(**rule) != Some(&Evidence::Violated)
        })
        .map(|(rule, _)| *rule)
        .collect();
    if !broken.is_empty() {
        let mut message = format!("the change would violate {}", broken.join(", "));
        let mut hints = Vec::new();
        for f in shown.iter().filter(|f| broken.contains(&f.finding.rule)) {
            message.push_str("\n  ");
            message.push_str(&f.line(&edited.name));
            if let Some(h) = &f.hint
                && !hints.contains(h)
            {
                hints.push(h.clone());
            }
        }
        return Err(Error {
            status: Status::Refused,
            message,
            hints,
        });
    }
    if before.conclusion == Conformance::Conformant && after.conclusion != Conformance::Conformant {
        return Err(Error::refuse(
            "could not establish conformance of the changed document",
        ));
    }
    let known: HashSet<_> = before.findings.iter().map(finding_key).collect();
    for f in shown
        .iter()
        .filter(|f| !known.contains(&finding_key(f.finding)))
    {
        writeln!(io.err, "warning: {}", f.line(&edited.name))?;
        if let Some(h) = &f.hint {
            writeln!(io.err, "hint: {h}")?;
        }
    }
    if let (Some(a), Some(b)) = (
        loaded.validation.conformant(),
        edited.validation.conformant(),
    ) {
        example_warnings(&a, &b, io)?;
    }
    Ok(())
}
fn finding_key(
    f: &openbindings::Finding,
) -> (&'static str, &'static str, Option<&openbindings::Pointer>) {
    (
        f.rule,
        f.code,
        f.location.as_ref().and_then(|p| p.pointer.as_ref()),
    )
}
fn example_warnings(
    before: &ConformantDocument,
    after: &ConformantDocument,
    io: &mut Output,
) -> Result<()> {
    for op in after.operations() {
        let Some(examples) = op.examples() else {
            continue;
        };
        let Some(old) = before.operation(op.key()) else {
            continue;
        };
        for (name, get, side) in [
            (
                "input",
                Example::input as fn(&Example) -> _,
                Side::input as fn(&openbindings::Operation) -> Side,
            ),
            ("output", Example::output, Side::output),
        ] {
            let new_side = side(&op);
            let old_side = side(&old);
            for example in &examples {
                let Some(value) = get(example) else { continue };
                let Some(previous) = old.example(example.key()).and_then(|e| get(&e)) else {
                    continue;
                };
                if let Outcome::Fails(problems) = new_side.check(&value, after)
                    && matches!(old_side.check(&previous, before), Outcome::Satisfies)
                {
                    for p in problems {
                        writeln!(
                            io.err,
                            "warning: {} example {} {name}: {}",
                            text::visible(op.key()),
                            text::visible(example.key()),
                            p.message
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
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
        return Err(Error::refuse(
            "the new source key breaks the name grammar (OBI-04)",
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
            "source {} already exists",
            json::quoted(new)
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
            ("updated", strings(paths)),
        ],
        format!(
            "renamed source {} to {new}; updated {}",
            text::visible(old),
            count(bindings.len(), "binding")
        ),
    );
    result.forgotten.push(old.into());
    Ok(result)
}
fn remove(key: &str, bindings: &[&str], m: &ArgMatches, plan: &mut Plan) -> Result<Finish> {
    let display = bindings
        .iter()
        .map(|k| text::visible(k))
        .collect::<Vec<_>>()
        .join(", ");
    let cascade = flag(m, "cascade");
    if !cascade && !bindings.is_empty() {
        return Err(Error::refuse(format!(
            "source {} is named by {display}",
            text::visible(key)
        ))
        .hint("give --cascade to remove those bindings too"));
    }
    let locations: Vec<_> = bindings.iter().map(|k| label("bindings", k)).collect();
    let mut edits: Vec<_> = locations.iter().map(|s| (s.clone(), None)).collect();
    edits.push((label("sources", key), None));
    plan.batch(edits)?;
    let mut summary = format!("removed source {}", text::visible(key));
    let mut fields = vec![("removed", strings([key]))];
    if cascade {
        fields.push(("cascaded", strings(&locations)));
    }
    if !locations.is_empty() {
        summary.push_str(&format!(
            "; cascaded {}: {display}",
            count(locations.len(), "binding")
        ));
    }
    let mut result = Finish::new(fields, summary);
    result.forgotten.push(key.into());
    Ok(result)
}
pub(super) fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
