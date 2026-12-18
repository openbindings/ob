use super::{Error, Result, guard};
use crate::{
    json::{self, Json},
    obi::Loaded,
    output::{self, Tense, Warnings},
    text,
};
use openbindings::{Document, JsonRef};
use std::{io::Write, ops::Range};

/// A single candidate snapshot and the RFC 6902 operations describing it.
pub(super) struct Change {
    pub doc: Document,
    pub patch: Vec<Json>,
    pub fields: Vec<(&'static str, Json)>,
    /// Each schema embedded, as the summary names it: `<uri> as
    /// schemas/<key>`, with why its key is not the natural one.
    pub embedded: Vec<String>,
    /// Each schema the edit embeds, by key, and the URI it was fetched for.
    pub fetched: Vec<(String, String)>,
}

impl Change {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            patch: Vec::new(),
            fields: Vec::new(),
            embedded: Vec::new(),
            fetched: Vec::new(),
        }
    }

    /// The one-line summary (STYLE S7): `embedded <uri> as schemas/<key>`,
    /// in a dry run `would embed ...` (STYLE S10), or `no change`.
    pub fn summary(&self, tense: Tense) -> String {
        if self.embedded.is_empty() {
            return "no change".into();
        }
        format!("{} {}", tense.verb(output::EMBED), self.embedded.join(", "))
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
    (mut out, mut err): (impl Write, impl Write),
    warnings: &Warnings,
) -> Result<()> {
    let changed = !change.patch.is_empty();
    let found = if changed {
        guard::check(loaded, &change)?
    } else {
        vec![]
    };
    if !dry_run {
        if path == "-" {
            output::display(&mut out, change.doc.as_bytes(), warnings)?;
        } else if changed {
            crate::storage::replace(path, &loaded.text, &change.doc.as_bytes())?;
        }
    }
    for warning in found {
        warnings.add(warning);
    }
    // A text dry run says what it would do before computing the diff.
    let summary = change.summary(Tense::of(dry_run));
    if as_json {
        let report = json::edit_report(
            &loaded.name,
            changed,
            !dry_run && changed,
            Json::Array(change.patch),
            change.fields,
        );
        let wrote = changed && !dry_run && path != "-";
        let files = wrote.then(|| text::name(path));
        json::report(&mut out, report, warnings)
            .map_err(|e| output::after(e, output::written(files.as_slice())))?;
    }
    if dry_run && !as_json {
        output::summary(&mut err, &summary)?;
        err.flush()?;
    }
    if dry_run && changed && !as_json {
        let old = std::str::from_utf8(&loaded.text)
            .map_err(|_| Error::trouble("cannot read original document text"))?;
        let bytes = change.doc.as_bytes();
        let new = std::str::from_utf8(&bytes)
            .map_err(|_| Error::trouble("cannot read edited document text"))?;
        let shown = text::visible(&loaded.name);
        crate::storage::diff_to(&mut out, &shown, old, new, warnings)?;
    }
    out.flush()?;
    if as_json || !dry_run {
        output::summary(&mut err, summary)?;
    }
    warnings.print(&mut err)?;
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
            // The file as given, what was not done, its code (choice 76) and
            // the way on (STYLE S4, S6; e2e6-ci F7), as every edit prints a
            // problem.
            let name = path.to_str().unwrap();
            let Error::Problem(problem) = err else {
                panic!("{err:?}");
            };
            assert_eq!(problem.status, crate::exit::Status::Refused);
            assert_eq!(problem.code, "ERR_DOCUMENT_CHANGED");
            assert_eq!(
                problem.printed(),
                format!(
                    "{name} changed after ob read it; nothing was written (ERR_DOCUMENT_CHANGED)\nhint: run the same command again to start from the file as it is now"
                )
            );
        });
        assert!(matches!(
            fs::read(&path).unwrap().as_slice(),
            b"first" | b"second"
        ));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
