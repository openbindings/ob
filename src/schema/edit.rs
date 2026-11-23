use super::{Error, Result, guard};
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
            // The file as given, what was not done, and the way on (STYLE
            // S4, S6; e2e6-ci F7).
            let name = path.to_str().unwrap();
            assert!(
                matches!(&err, Error::Command(status, message) if *status == crate::exit::Status::Refused
                    && *message == format!("{name} changed after ob read it; nothing was written\nhint: run the same command again to start from the file as it is now")),
                "{err:?}"
            );
        });
        assert!(matches!(
            fs::read(&path).unwrap().as_slice(),
            b"first" | b"second"
        ));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
