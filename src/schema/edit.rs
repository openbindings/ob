use super::{Error, Result, guard, inventory::Inventory, schema_member, schema_path};
use crate::{
    json::{self, Json},
    obi::Loaded,
    text,
};
use openbindings::{Document, Edit, JsonRef};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    ops::Range,
    path::Path,
};

/// A single candidate snapshot and the RFC 6902 operations describing it.
pub(super) struct Change {
    pub doc: Document,
    pub patch: Vec<Json>,
    pub fields: Vec<(&'static str, Json)>,
    pub summary: String,
    pub renamed: Option<(String, String)>,
}

impl Change {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            patch: Vec::new(),
            fields: Vec::new(),
            summary: "no change".into(),
            renamed: None,
        }
    }
}

pub(super) fn range(value: JsonRef<'_>) -> Range<usize> {
    let start = value.location().byte_offset;
    start..start + value.text().len()
}

/// The SDK's set/remove preserve opaque tokens. For a key rename or formatted
/// insertion, splice only SDK-located token ranges and readmit the exact bytes.
pub(super) fn splice(doc: &Document, mut edits: Vec<(Range<usize>, String)>) -> Result<Document> {
    edits.sort_by_key(|(r, _)| r.start);
    let limit = doc.limits().max_bytes;
    let mut size = doc.as_bytes().len();
    for (r, _) in &edits {
        size = size
            .checked_sub(r.len())
            .ok_or_else(|| Error::refused("overlapping schema edits"))?;
    }
    for (_, value) in &edits {
        size = size
            .checked_add(value.len())
            .filter(|&n| n <= limit)
            .ok_or_else(|| Error::refused("the edited document exceeds the SDK byte limit"))?;
    }
    let mut bytes = Vec::with_capacity(size);
    let mut cursor = 0;
    for (r, value) in edits {
        let before = doc
            .as_bytes()
            .get(cursor..r.start)
            .ok_or_else(|| Error::refused("overlapping schema edits"))?;
        bytes.extend_from_slice(before);
        bytes.extend_from_slice(value.as_bytes());
        cursor = r.end;
    }
    bytes.extend_from_slice(&doc.as_bytes()[cursor..]);
    Document::parse_owned_with_limits(bytes, doc.limits())
        .map_err(|e| Error::refused(format!("cannot admit the edited document ({})", e.code())))
}

pub(super) fn remove(loaded: &Loaded, doc: &Document, key: &str) -> Result<Change> {
    schema_member(loaded, doc, key)?;
    let refs = Inventory::read(doc)?;
    let path = schema_path(key);
    let inside = format!("{path}/");
    let mut err = Error::refused(format!(
        "schema {} is referenced, so nothing was written",
        text::visible(key)
    ));
    for site in refs
        .removal_sites(key)
        .into_iter()
        .filter(|s| !s.pointer().starts_with(&inside))
    {
        err.lines.push(format!(
            "  {} (at {})",
            json::quoted(site.reference.spelling.as_deref().unwrap_or("")),
            text::at(&site.reference.location.pointer)
        ));
    }
    if !err.lines.is_empty() {
        return Err(err.hint(
            "change those references in your editor or with ob patch before removing the schema",
        ));
    }

    let candidate = doc
        .edit(&[Edit::remove(&["schemas", key])])
        .map_err(|e| Error::refused(e.to_string()))?;
    let mut change = Change::new(candidate);
    change.patch.push(Json::Object(vec![
        ("op", Json::string("remove")),
        ("path", Json::string(path)),
    ]));
    change
        .fields
        .push(("removed", Json::Array(vec![Json::string(key)])));
    change.summary = format!("removed schema {}", text::visible(key));
    Ok(change)
}

pub(super) fn finish(
    loaded: &Loaded,
    change: Change,
    path: &str,
    dry_run: bool,
    as_json: bool,
    mut out: impl Write,
    mut err: impl Write,
) -> Result<()> {
    let changed = !change.patch.is_empty();
    let warnings = if changed {
        guard::check(loaded, &change)?
    } else {
        vec![]
    };
    if !dry_run {
        if path == "-" {
            out.write_all(change.doc.as_bytes())?;
        } else if changed {
            replace(Path::new(path), &loaded.text, change.doc.as_bytes()).map_err(|e| {
                Error::trouble(format!("cannot write {}: {e}", text::visible(path)))
            })?;
        }
    }
    for warning in warnings {
        writeln!(err, "{warning}")?;
    }
    if !dry_run || !changed {
        writeln!(err, "{}", change.summary)?;
    }
    if as_json {
        let mut fields = vec![
            ("formatVersion", Json::Number(1)),
            ("document", Json::string(&loaded.name)),
            (
                "change",
                Json::string(if changed { "changed" } else { "no-change" }),
            ),
            ("applied", Json::Bool(!dry_run && changed)),
            ("patch", Json::Array(change.patch)),
        ];
        fields.extend(change.fields);
        json::write(&mut out, &Json::Object(fields))?;
    } else if changed && dry_run {
        let old = std::str::from_utf8(&loaded.text)
            .map_err(|_| Error::trouble("cannot read original document text"))?;
        let new = std::str::from_utf8(change.doc.as_bytes())
            .map_err(|_| Error::trouble("cannot read edited document text"))?;
        let shown = text::visible(&loaded.name);
        write!(
            out,
            "{}",
            similar::TextDiff::from_lines(old, new)
                .unified_diff()
                .header(&shown, &shown)
        )?;
    }
    Ok(())
}

/// Lock the file read by a cooperating writer, then compare against the original
/// bytes at the destination. An edit made while acquiring resources survives.
fn replace(path: &Path, before: &[u8], after: &[u8]) -> io::Result<()> {
    let destination = path.canonicalize()?;
    if !fs::metadata(&destination)?.is_file() {
        return Err(io::Error::other(
            "only a regular file can be replaced in place",
        ));
    }
    let lock = File::open(&destination)?;
    lock.lock()?;
    let current = File::open(&destination)?;
    let mut bytes = Vec::new();
    current
        .take(before.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != before {
        return Err(io::Error::other("the document changed since it was read"));
    }
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("no parent directory"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.as_file()
        .set_permissions(fs::metadata(&destination)?.permissions())?;
    tmp.write_all(after)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&destination).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_edits_with_the_same_original_save_only_one_revision() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = temp.path().join("document");
        fs::write(&path, b"original").unwrap();
        std::thread::scope(|scope| {
            let a = scope.spawn(|| replace(&path, b"original", b"first"));
            let b = scope.spawn(|| replace(&path, b"original", b"second"));
            let outcomes = [a.join().unwrap(), b.join().unwrap()];
            assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
            let err = outcomes.into_iter().find_map(|r| r.err()).unwrap();
            assert!(err.to_string().contains("changed since it was read"));
        });
        assert!(matches!(
            fs::read(&path).unwrap().as_slice(),
            b"first" | b"second"
        ));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
