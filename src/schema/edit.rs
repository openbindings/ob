use super::{Error, Result, guard, inventory::Inventory, schema_member, schema_path};
use crate::{
    json::{self, Json},
    obi::Loaded,
    text,
};
use openbindings::{Document, JsonRef};
use std::{io::Write, ops::Range};

/// A single candidate snapshot and the RFC 6902 operations describing it.
pub(super) struct Change {
    pub doc: Document,
    pub patch: Vec<Json>,
    pub fields: Vec<(&'static str, Json)>,
    pub summary: String,
    pub renamed: Option<(String, String)>,
    /// Each schema the edit embeds, by key, and the URI it was fetched for.
    pub fetched: Vec<(String, String)>,
}

impl Change {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            patch: Vec::new(),
            fields: Vec::new(),
            summary: "no change".into(),
            renamed: None,
            fetched: Vec::new(),
        }
    }
}

pub(super) fn range(value: JsonRef<'_>) -> Range<usize> {
    let start = value.location().byte_offset;
    start..start + value.text().len()
}

/// For a key rename or formatted insertion, splice only SDK-located token
/// ranges, on the splices every edit command shares, and readmit the bytes.
pub(super) fn splice(doc: &Document, edits: Vec<(Range<usize>, String)>) -> Result<Document> {
    let mut splices = crate::documents::Splices::new(doc);
    for (range, text) in edits {
        splices.splice(range, text);
    }
    Ok(splices.apply()?)
}

pub(super) fn remove(loaded: &Loaded, doc: &Document, key: &str) -> Result<Change> {
    schema_member(loaded, doc, key)?;
    let refs = Inventory::read(doc)?;
    let path = schema_path(key);
    let inside = format!("{path}/");
    let sites: Vec<_> = refs
        .removal_sites(key)
        .into_iter()
        .filter(|s| !s.pointer().starts_with(&inside))
        .map(|site| {
            format!(
                "{} (at {})",
                text::visible(&json::quoted(
                    site.reference.spelling.as_deref().unwrap_or("")
                )),
                text::at(&site.reference.location.pointer)
            )
        })
        .collect();
    if !sites.is_empty() {
        let message = crate::documents::still_named(
            &format!("schema {}", text::visible(key)),
            &[("reference", sites.len())],
            &sites,
        );
        return Err(Error::refused(message).hint(
            "change those references in your editor or with ob patch before removing the schema",
        ));
    }

    // The shared writer closes up a map the removal empties (documents::write).
    let candidate = crate::documents::write(doc, &[(path.clone(), None)])?;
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
            crate::storage::replace(path, &loaded.text, change.doc.as_bytes())?;
        }
    }
    // The summary, then the warnings (STYLE S2).
    if !dry_run || !changed {
        crate::output::summary(&mut err, change.summary)?;
    }
    for warning in warnings {
        writeln!(err, "{warning}")?;
    }
    if as_json {
        let report = json::edit_report(
            &loaded.name,
            changed,
            !dry_run && changed,
            Json::Array(change.patch),
            change.fields,
        );
        json::write(&mut out, &report)?;
    } else if changed && dry_run {
        let old = std::str::from_utf8(&loaded.text)
            .map_err(|_| Error::trouble("cannot read original document text"))?;
        let new = std::str::from_utf8(change.doc.as_bytes())
            .map_err(|_| Error::trouble("cannot read edited document text"))?;
        let shown = text::visible(&loaded.name);
        crate::storage::diff_to(&mut out, &shown, old, new)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{error::Error, storage::replace};
    use std::fs;
    #[test]
    fn concurrent_edits_with_the_same_original_save_only_one_revision() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = temp.path().join("document");
        fs::write(&path, b"original").unwrap();
        std::thread::scope(|scope| {
            let a = scope.spawn(|| replace(path.to_str().unwrap(), b"original", b"first"));
            let b = scope.spawn(|| replace(path.to_str().unwrap(), b"original", b"second"));
            let outcomes = [a.join().unwrap(), b.join().unwrap()];
            assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
            let err = outcomes.into_iter().find_map(|r| r.err()).unwrap();
            assert!(
                matches!(err, Error::Command(_, message) if message.contains("changed since it was read"))
            );
        });
        assert!(matches!(
            fs::read(&path).unwrap().as_slice(),
            b"first" | b"second"
        ));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
