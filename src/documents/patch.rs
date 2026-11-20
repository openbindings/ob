use super::*;
use crate::json::{self, Json};
use std::fs::File;

pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let path = arg(m, "obi");
    local(path)?;
    let patch_path = arg(m, "patch");
    let patch = read_patch(patch_path)?;
    let dry = m.get_flag("dry-run");
    let (before, _lock) = storage::read(path, !dry)?;
    let original = before
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&before, path))?;
    let mut changes = edit::apply(original, &patch)?;
    // A document in ob's layout stays in it, so ob fmt --check still passes.
    if let Some(laid_out) = layout::kept(original, &changes.doc) {
        changes.doc = laid_out;
    }
    let changed = original.as_bytes() != changes.doc.as_bytes()
        && original.value().semantic_eq(changes.doc.value()) != Some(true);
    let doc = if changed { &changes.doc } else { original };
    if changed {
        let validation = doc.validate().map_err(|r| Error::refused(format!(
            "the patch would declare OpenBindings {}, outside the 0.2 line this ob reads, so nothing was written (ERR_UNSUPPORTED_VERSION)\nhint: ob help documents says which versions this ob reads",
            text::visible(r.declared())
        )))?;
        let after = Loaded {
            name: before.name.clone(),
            text: doc.as_bytes().into(),
            validation,
        };
        guard::check(&before, &after)?;
    }
    let json = arg(m, "format") == "json";
    if !dry && (changed || path == "-") {
        storage::write(path, doc.as_bytes(), true)?;
    }
    if json {
        let report = json::edit_report(
            &before.name,
            changed,
            !dry && changed,
            Json::Exact(patch.clone()),
            [],
        );
        json::write(&mut io::stdout().lock(), &report)?;
    } else if dry && changed {
        storage::diff(
            &before.name,
            std::str::from_utf8(original.as_bytes()).expect("admitted document"),
            std::str::from_utf8(doc.as_bytes()).expect("admitted document"),
        )?;
    }
    if !changed {
        crate::output::summary(&mut io::stderr().lock(), "no change")?;
    } else if !dry {
        crate::output::summary(&mut io::stderr().lock(), changes.summary())?;
    }
    Ok(Status::Done)
}

fn read_patch(patch_path: &str) -> Result<JsonValue> {
    let bytes = if patch_path == "-" {
        obi::admitted(io::stdin().lock())
            .map_err(|e| Error::usage(format!("cannot read patch <stdin>: {}", obi::reason(&e))))
    } else {
        File::open(patch_path)
            .and_then(obi::admitted)
            .map_err(|e| storage::unreadable(patch_path, &e))
    }?;
    JsonValue::parse_owned_with_limits(bytes, openbindings::JsonLimits::default())
        .map_err(|e| Error::usage(format!("cannot read patch {}: {e}", obi::name(patch_path))))
}
