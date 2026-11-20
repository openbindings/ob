use super::*;
pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let mut result = Status::Done;
    for path in m
        .get_many::<String>("obi")
        .expect("one or more document arguments")
    {
        result = result.and(finish(one(path, m))?);
    }
    Ok(result)
}
fn one(path: &str, m: &ArgMatches) -> Result<Status> {
    local(path)?;
    let writing = !m.get_flag("canonical") && !m.get_flag("check") && !m.get_flag("dry-run");
    let (loaded, _lock) = storage::read(path, writing).map_err(|e| match e {
        Error::Command(_, s) if s.ends_with(": no such file") => {
            Error::usage(format!("{path} does not exist"))
        }
        other => other,
    })?;
    let doc = loaded
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&loaded, path))?;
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
        writeln!(io::stdout().lock(), "{}", loaded.name)?;
    } else if !dry && !check && (changed || path == "-") {
        storage::write(path, after.as_bytes(), true)?;
        if path != "-" {
            crate::output::summary(&mut io::stderr().lock(), format_args!("formatted {path}"))?;
        }
    }
    Ok(if check && changed {
        Status::No
    } else {
        Status::Done
    })
}
