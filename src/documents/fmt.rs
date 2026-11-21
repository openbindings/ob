use super::*;
pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let mut result = Status::Done;
    let paths: Vec<_> = m
        .get_many::<String>("obi")
        .expect("one or more document arguments")
        .collect();
    let several = paths.len() > 1;
    for path in paths {
        result = result.and(finish(one(path, several, m))?);
    }
    Ok(result)
}
fn one(path: &str, several: bool, m: &ArgMatches) -> Result<Status> {
    if m.get_flag("canonical") && obi::is_url(path) {
        // --canonical writes nothing, but reads a file as every fmt does;
        // ob show reads the URL and gives it the bytes as stored.
        let url = text::public_url(path);
        let shown = if url == path {
            text::shell(path).into_owned()
        } else {
            "<url>".to_owned()
        };
        return Err(Error::usage(format!(
            "ob fmt --canonical reads a path or -, not a URL\nhint: ob show {shown} -F json | ob fmt --canonical -"
        )));
    }
    local(CommandId::Fmt, path)?;
    let writing = !m.get_flag("canonical") && !m.get_flag("check") && !m.get_flag("dry-run");
    let (loaded, _lock) = storage::read(path, writing)?;
    let doc = loaded
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&loaded, path))?;
    require_version(&loaded, path, "ob does not format it")?;
    if m.get_flag("canonical") {
        let rendered = canonical::render(doc.value(), &loaded)?;
        io::stdout().lock().write_all(rendered.as_bytes())?;
        return Ok(Status::Done);
    }
    let after = layout::format(doc)?;
    let before = std::str::from_utf8(doc.as_bytes()).expect("admitted JSON is UTF-8");
    let changed = before != after;
    let dry = m.get_flag("dry-run");
    let check = m.get_flag("check");
    if changed && dry {
        storage::diff(&loaded.name, before, &after)?;
    } else if changed && check {
        // One file a line, its name escaped as validate escapes it, so a
        // name holding a newline cannot read as two files (e2e2-ci).
        writeln!(io::stdout().lock(), "{}", text::visible(&loaded.name))?;
    } else if !dry && !check && (changed || path == "-") {
        storage::write(path, after.as_bytes(), true)?;
    }
    // Every edit says what it did, as fmt does when it formats (R5, STYLE
    // S7 and S10). --check is a predicate: it answers by the files it lists.
    if !check && (!changed || !dry) {
        let summary = if changed {
            format!("formatted {}", text::visible(&loaded.name))
        } else if several {
            format!("{}: no change", text::visible(&loaded.name))
        } else {
            "no change".to_owned()
        };
        crate::output::summary(&mut io::stderr().lock(), summary)?;
    }
    Ok(if check && changed {
        Status::No
    } else {
        Status::Done
    })
}
