use super::*;
use crate::json::{self, Json};
use std::fs::File;

pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let path = arg(m, "obi");
    local(CommandId::Patch, path)?;
    let patch_path = arg(m, "patch");
    let patch = read_patch(patch_path)?;
    let dry = m.get_flag("dry-run");
    let (before, _lock) = storage::read(path, !dry)?;
    let original = before
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&before, path))?;
    require_version(&before, path, "nothing was written")?;
    let mut changes = edit::apply(original, &patch)?;
    // A document in ob's layout stays in it, so ob fmt --check still passes.
    if let Some(laid_out) = layout::kept(original, &changes.doc) {
        changes.doc = laid_out;
    }
    let changed = original.as_bytes() != changes.doc.as_bytes()
        && original.value().semantic_eq(changes.doc.value()) != Some(true);
    let doc = if changed { &changes.doc } else { original };
    let lines = if changed {
        guard::Guard::patch().check(&before, doc)?
    } else {
        Vec::new()
    };
    let json = arg(m, "format") == "json";
    // A source entry the patch changes the kind or data of, renames or
    // removes starts with no stored context, as after a source edit (choice
    // 49): the write removes it and says so; a dry run warns of it.
    let mut summary = changes.summary();
    let mut fields = Vec::new();
    let mut context = Vec::new();
    if dry && changed {
        context = crate::sources::context_warnings(path, original, doc)?;
    } else if !dry && (changed || path == "-") {
        let write = || storage::write(path, doc.as_bytes(), true);
        if crate::sources::commit_edit(path, original, doc, write)? {
            summary.push_str("; removed stored context");
            fields.push(("contextRemoved", Json::Bool(true)));
        }
    }
    if !context.is_empty() {
        fields.push(("contextRemoved", Json::Bool(true)));
    }
    if json {
        let report = json::edit_report(
            &before.name,
            changed,
            !dry && changed,
            laid_out(&patch),
            fields,
        );
        json::write(&mut io::stdout().lock(), &report)?;
    } else if dry && changed {
        storage::diff(
            &before.name,
            std::str::from_utf8(original.as_bytes()).expect("admitted document"),
            std::str::from_utf8(doc.as_bytes()).expect("admitted document"),
        )?;
    }
    // The summary, then the warnings, each guard hint after the finding it
    // explains (STYLE S2).
    let mut err = io::stderr().lock();
    if !changed {
        crate::output::summary(&mut err, "no change")?;
    } else if !dry {
        crate::output::summary(&mut err, summary)?;
    }
    if changed {
        for line in changes.warnings().chain(lines).chain(context) {
            writeln!(err, "{line}")?;
        }
    }
    Ok(Status::Done)
}

/// The patch for the report, laid out as every edit report lays out its
/// patch (STYLE S12, inventory S12-3): an array of operation objects, a
/// member to a line, each value laid out as ob fmt lays it out. Every
/// member and token stays as the patch spells it.
fn laid_out(patch: &JsonValue) -> Json {
    let Some(items) = patch.view().elements() else {
        return Json::Exact(patch.clone());
    };
    Json::Array(
        items
            .map(|item| match item.members() {
                Some(members) => Json::Members(
                    members
                        .map(|m| {
                            // The value starts after `      "<name>": `.
                            let column = 8 + m.name.text().chars().count();
                            (
                                m.name.text().to_owned(),
                                report_value(m.value, column, false),
                            )
                        })
                        .collect(),
                ),
                None => Json::Exact(item.to_owned()),
            })
            .collect(),
    )
}

/// The hint after a rename of the key `old` to `new` leaves binding keys
/// that spell `old`, `stale`, in `doc`: binding keys are names, not
/// references, so they keep it. It gives the ob patch command that renames
/// each one, with `new` where `old` stood (STYLE S6), unless a new key is
/// already another binding's, which the move would replace: then the names
/// are the author's to choose. Operation rename and source rename give it.
pub(crate) fn stale_binding_keys(
    argument: &str,
    doc: &Document,
    stale: &[&str],
    old: &str,
    new: &str,
) -> String {
    let one = stale.len() == 1;
    let listed = |keys: &mut dyn Iterator<Item = &str>| {
        keys.map(text::visible).collect::<Vec<_>>().join(", ")
    };
    let said = format!(
        "binding keys are names, so {} still {} {}",
        listed(&mut stale.iter().copied()),
        if one { "says" } else { "say" },
        text::visible(old),
    );
    let pronoun = if one { "it" } else { "them" };
    let renames: Vec<(&str, String)> = stale
        .iter()
        .map(|&key| (key, key.replacen(old, new, 1)))
        .collect();
    let bindings = doc.value().get("bindings");
    let taken = |to: &str| {
        bindings.and_then(|b| b.get(to)).is_some()
            || renames.iter().filter(|(_, other)| other == to).count() > 1
    };
    if renames.iter().any(|(_, to)| taken(to)) {
        return format!("{said}; change {pronoun} in your editor or with ob patch");
    }
    format!(
        "{said}; to rename {pronoun} to {}:\n    {}",
        listed(&mut renames.iter().map(|(_, to)| to.as_str())),
        renames_command(argument, "bindings", &renames)
    )
}

/// The ob patch command a hint gives to rename members of the root map
/// `map`, each `(from, to)`, as RFC 6902 renames a member: a move, which ob
/// patch applies where the member stands. The patch is the argument itself,
/// as ob patch takes one, so the command runs as copied (STYLE S6).
fn renames_command(argument: &str, map: &str, renames: &[(&str, String)]) -> String {
    let pointer = |key: &str| {
        json::quoted(&format!(
            "/{map}/{}",
            key.replace('~', "~0").replace('/', "~1")
        ))
    };
    let moves: Vec<_> = renames
        .iter()
        .map(|(from, to)| {
            format!(
                r#"{{"op":"move","from":{},"path":{}}}"#,
                pointer(from),
                pointer(to)
            )
        })
        .collect();
    format!(
        "ob patch {} {}",
        text::hint_document(argument),
        text::shell(&format!("[{}]", moves.join(",")))
    )
}

/// The patch argument: a file, `@FILE`, `-` for standard input, or the patch
/// inline, as every other value argument takes JSON (spine, R5). A JSON Patch
/// is an array, so an argument that starts with `[` is the patch itself.
fn read_patch(argument: &str) -> Result<JsonValue> {
    let (bytes, shown) = if argument == "-" {
        let bytes = obi::admitted(io::stdin().lock()).map_err(|e| {
            Error::usage(format!(
                "cannot read the patch from standard input: {}",
                obi::reason(&e)
            ))
        })?;
        (bytes, "<stdin>".to_owned())
    } else if argument.trim_start().starts_with('[') {
        (argument.as_bytes().to_vec(), "<patch>".to_owned())
    } else {
        let file = argument.strip_prefix('@').unwrap_or(argument);
        let bytes = File::open(file)
            .and_then(obi::admitted)
            .map_err(|e| storage::unreadable(&text::visible(file), &e))?;
        (bytes, text::visible(file).into_owned())
    };
    JsonValue::parse_owned_with_limits(bytes, openbindings::JsonLimits::default())
        .map_err(|e| Error::usage(format!("{shown} is not JSON: {e}")))
}
