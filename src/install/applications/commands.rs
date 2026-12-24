//! `ob runtime register`, `list`, `show`, `remove`, `expose`, `unexpose` and
//! `restore`.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, bundled,
    exposure::{Address, Conflict, Exposure, conflicts},
    names, origin,
    paths::Path,
    registration::{Claims, fingerprint},
    repairs, run,
    store::{Facts, Record},
    trouble, unreadable,
};
use crate::{
    exit::Status,
    install::{
        Answer, arg,
        folder::{self, Unreadable},
        read, table, uncoded,
    },
    json::Json,
    obi::Problem,
    output::{Warning, Warnings},
    text,
};
use clap::ArgMatches;
use std::time::{SystemTime, UNIX_EPOCH};

const REGISTER: &str = "runtime register";
/// Its argument, as usage names it.
const OBI: &str = "<obi>";

pub(in crate::install) fn register(
    args: &ArgMatches,
    json: bool,
    warnings: &Warnings,
) -> Result<Answer> {
    let name = arg(args, "name")?;
    if let Some(refusal) = names::refusal(name) {
        return Err(uncoded(refusal).hint(format!("ob {REGISTER} --help shows the syntax")));
    }
    let exposures = match args.get_one::<String>("at") {
        Some(_) => vec![Exposure {
            address: path(args, REGISTER)?,
            operation: None,
        }],
        None => vec![],
    };
    // Before the document is read, and again once no other ob can write.
    if let Some(store) = Store::read()? {
        free(&store, name)?;
        accepted(&store, &exposures, None)?;
    } else {
        fits(&[], &exposures)?;
    }
    let given = arg(args, "obi")?;
    let (document, loaded) = read::document(given, REGISTER, OBI, None, warnings)?;
    let validate = read::validate(given, OBI);
    let kind_data = crate::validate::kind_data_warning(given, &document, &loaded, &validate)
        .map_err(|e| trouble(crate::obi::reason(&e)))?;
    let facts = Facts {
        registration: Registration::new(
            random_id()?,
            name.to_owned(),
            &document,
            origin(given, &loaded)?,
            utc(SystemTime::now()),
        ),
        exposures,
    };
    let store = Store::write()?;
    free(&store, name)?;
    let mut warnings = accepted(&store, &facts.exposures, None)?;
    store.save(&facts, &document.as_bytes())?;
    warnings.extend(kind_data.map(Warning::new));
    warnings.extend(mistaken(&facts.registration, &facts.exposures));
    let registration = &facts.registration;
    let mut summary = format!("registered {name} from {}", shown(registration));
    if let Some(title) = title(registration) {
        summary.push_str(&format!("; it calls itself {title}"));
    }
    for exposure in &facts.exposures {
        summary.push_str(&format!("; its commands are below ob {}", exposure.address));
    }
    let answer = if json {
        Answer::report("application", report(&facts))
    } else {
        Answer::text(format!("{}\n", argument(name)))
    };
    Ok(answer
        .summary(summary)
        .done(format!("application {name} was registered"))
        .warnings(warnings))
}
fn free(store: &Store, name: &str) -> Result<()> {
    if !store.holds(name)? {
        return Ok(());
    }
    Err(Problem::new(
        Status::Refused,
        CODE,
        format!("an application is already registered as {name}"),
    )
    .hint(format!(
        "register this one under another name, or remove that one first: ob runtime remove {name}"
    )))
}

/// Warns of an application that a person could take for one that comes with
/// ob, because of its name or a command. Either is anyone's to use.
fn mistaken(registration: &Registration, exposures: &[Exposure<Path>]) -> Option<Warning> {
    if matches!(registration.origin, Origin::Bundled { .. }) {
        return None;
    }
    let name = &registration.name;
    let taken = bundled::named(name).map(|_| format!("the name {name}"));
    let command = || {
        let path = &exposures
            .iter()
            .find(|exposure| bundled::holder(&exposure.address).is_some())?
            .address;
        Some((bundled::holder(path)?, format!("ob {path}")))
    };
    let (bundled, what) = match taken {
        Some(what) => (bundled::named(name)?, what),
        None => command()?,
    };
    Some(Warning::new(format!(
        "{} is not the application {} that comes with ob, which uses {what} too",
        argument(name),
        bundled.name
    )))
}

/// The path `--at` gives.
fn path(args: &ArgMatches, command: &str) -> Result<Path> {
    Path::read(arg(args, "at")?)
        .map_err(|refusal| uncoded(refusal).hint(format!("ob {command} --help shows the syntax")))
}
/// Refuses new commands that could not stand beside all others, and warns of
/// a registration that may have the same ones, where ob cannot tell. With
/// `replaced`, one registration has only those commands and not its saved ones.
fn accepted(
    store: &Store,
    proposed: &[Exposure<Path>],
    replaced: Option<(&str, &[Exposure<Path>])>,
) -> Result<Vec<Warning>> {
    let mut all = Vec::new();
    let mut warnings = Vec::new();
    for (name, facts) in store.all(|_| ())? {
        if let Some((_, kept)) = replaced.filter(|(replaced, _)| *replaced == name) {
            all.push((name, kept.to_vec()));
            continue;
        }
        match facts {
            Ok(facts) => all.push((name, facts.exposures)),
            Err(unread) if !proposed.is_empty() => warnings.push(
                Warning::new(format!(
                    "cannot tell whether application {name} has the same command: {}",
                    unread.reason(&store.path(&name))
                ))
                .hints(repairs(&name, unread)),
            ),
            Err(_) => {}
        }
    }
    fits(&all, proposed)?;
    Ok(warnings)
}
fn fits(all: &[(String, Vec<Exposure<Path>>)], proposed: &[Exposure<Path>]) -> Result<()> {
    let every: Vec<_> = all.iter().flat_map(|(_, exposures)| exposures).collect();
    let found = conflicts(&every, Path::reserved, proposed);
    let Some(first) = found.first() else {
        return Ok(());
    };
    let refused = |message: String| Problem::new(Status::Refused, CODE, message);
    Err(match first {
        Conflict::Reserved(path) => refused(format!(
            "{path} cannot lead to an application: ob keeps the word {} for itself",
            path.words()[0]
        ))
        .hint("--at takes a path that starts with another word".into()),
        Conflict::Overlaps(path, other) => {
            let holds =
                |(_, held): &&(String, Vec<_>)| held.iter().any(|e| std::ptr::eq(e, *other));
            let holder = all.iter().find(holds).map_or("", |(name, _)| name);
            let taken = &other.address;
            let leads = leads(other.operation.as_deref(), holder);
            refused(if *path == taken {
                format!("ob {path} is taken: it leads to {leads}")
            } else {
                format!("ob {path} cannot stand beside ob {taken}, which leads to {leads}")
            })
            .hint(format!(
                "ob runtime unexpose {holder} --at {} frees the path",
                text::shell(&taken.to_string())
            ))
        }
    })
}

/// Reads one application for a change, held against every other writer.
fn changing(
    name: &str,
    read: impl Fn(&Store, &str) -> Record<(Facts, Vec<u8>)>,
) -> Result<(super::store::Writing, Facts, Vec<u8>)> {
    if !names::shaped(name) || Store::read()?.is_none() {
        return Err(absent(&argument(name)));
    }
    let store = Store::write()?;
    let (facts, document) =
        read(&store, name).map_err(|unread| unreadable(&store, name, unread))?;
    Ok((store, facts, document))
}

pub(in crate::install) fn expose(args: &ArgMatches, json: bool) -> Result<Answer> {
    let name = arg(args, "name")?;
    let path = path(args, "runtime expose")?;
    let (store, mut facts, bytes) = changing(name, Store::document)?;
    let mut warnings = Vec::new();
    let operation = match args.get_one::<String>("operation") {
        None => None,
        Some(wanted) => {
            let (key, unavailable) = run::operation(&bytes, wanted).ok_or_else(|| {
                uncoded(format!(
                    "{} has no operation {}",
                    argument(name),
                    text::visible(&crate::json::quoted(wanted))
                ))
                .hint(format!("ob show {} lists them", argument(name)))
            })?;
            if let Some(reason) = unavailable {
                warnings.push(Warning::new(format!(
                    "ob cannot call {}: {}",
                    text::visible(&crate::json::quoted(&key)),
                    text::visible(&reason)
                )));
            }
            Some(key)
        }
    };
    let exposure = Exposure {
        address: path,
        operation,
    };
    let already = facts.exposures.contains(&exposure);
    if !already {
        let proposed = std::slice::from_ref(&exposure);
        warnings.extend(accepted(&store, proposed, None)?);
        warnings.extend(mistaken(&facts.registration, proposed));
        facts.exposures.push(exposure.clone());
        store.save(&facts, &bytes)?;
    }
    let command = format!("ob {}", exposure.address);
    let leads = leads(exposure.operation.as_deref(), name);
    let answer = if json {
        Answer::report("application", report(&facts))
    } else {
        Answer::text(format!("{command}\n"))
    };
    let now = if already { "already" } else { "now" };
    Ok(answer
        .summary(format!("{command} {now} leads to {leads}"))
        .done(format!("{command} was added"))
        .warnings(warnings))
}

pub(in crate::install) fn unexpose(args: &ArgMatches) -> Result<Answer> {
    let name = arg(args, "name")?;
    let path = path(args, "runtime unexpose")?;
    // A damaged document keeps no path from another application.
    let (store, mut facts, bytes) = changing(name, Store::whatever_follows)?;
    let before = facts.exposures.len();
    facts.exposures.retain(|exposure| exposure.address != path);
    let summary = if facts.exposures.len() == before {
        format!("already absent: ob {path} of {}", argument(name))
    } else {
        store.save(&facts, &bytes)?;
        format!("removed ob {path}; {} stays registered", argument(name))
    };
    Ok(Answer::text(String::new()).summary(summary))
}

/// Brings back an application that comes with ob, and the commands it starts
/// with. It reads no document but its own, and calls nothing.
pub(in crate::install) fn restore(args: &ArgMatches, json: bool) -> Result<Answer> {
    let name = arg(args, "name")?;
    let bundled = bundled::named(name).ok_or_else(|| {
        let names: Vec<_> = bundled::ALL.iter().map(|b| b.name.to_owned()).collect();
        uncoded(format!(
            "no application {} comes with ob",
            text::visible(&crate::json::quoted(name))
        ))
        .hint(format!("ob comes with {}", text::series(&names, "and")))
    })?;
    let initial = match args.get_one::<String>("at") {
        Some(_) => vec![Exposure {
            address: path(args, "runtime restore")?,
            operation: None,
        }],
        None => bundled.exposures(),
    };
    let yes = args.get_flag("yes");
    let (digest, mut differences) = match restored(bundled, &initial, json, |_| yes)? {
        Restored::Done(answer) => return Ok(answer),
        Restored::Differs(digest, differences) => (digest, differences),
    };
    let application = argument(name);
    let differs = format!("this ob comes with another version of {application}");
    // No lock is held while a person reads, so a yes is for the document they
    // were shown the difference from.
    if !args.get_flag("no-input") && crate::service::prompt::interactive() {
        eprint(&differs, &differences)?;
        // They are said once.
        differences.clear();
        if crate::service::ask("Put it in place of the saved one? [y/N] ")?
            && let Restored::Done(answer) = restored(bundled, &initial, json, |now| now == digest)?
        {
            return Ok(answer);
        }
    }
    let mut problem = Problem::new(
        Status::Refused,
        CODE,
        format!("{differs}, and nothing was changed"),
    );
    problem.details = differences;
    let at = match args.get_one::<String>("at") {
        Some(path) => format!(" --at {}", text::shell(path)),
        None => String::new(),
    };
    Err(problem.hint(format!(
        "ob runtime restore {name}{at} --yes puts it in place of the saved one"
    )))
}
fn eprint(line: &str, details: &[String]) -> Result<()> {
    let mut lines = format!("{line}:\n");
    for detail in details {
        lines.push_str(&format!("  {detail}\n"));
    }
    std::io::Write::write_all(&mut crate::output::stderr(), lines.as_bytes())
        .map_err(|e| trouble(crate::obi::reason(&e)))
}

enum Restored {
    Done(Answer),
    /// The saved document is whole and another one. It has this digest.
    Differs(String, Vec<String>),
}
/// Restores under one lock and with one rename. `agreed` says whether a whole
/// document with a digest may give way to another version.
fn restored(
    bundled: &bundled::Bundled,
    initial: &[Exposure<Path>],
    json: bool,
    agreed: impl Fn(&str) -> bool,
) -> Result<Restored> {
    let name = bundled.name;
    let document = bundled.document();
    let digest = fingerprint(&document.as_bytes());
    let store = Store::write()?;
    let mut warnings = Vec::new();
    let (whole, saved) = match store.document(name) {
        Ok((facts, text)) => (Some(text), Ok(facts)),
        // The document alone may be damaged.
        Err(Unreadable::Invalid) => (None, store.facts(name)),
        Err(unread) => (None, Err(unread)),
    };
    let damaged = whole.is_none() && !matches!(saved, Err(Unreadable::Missing));
    let lost = saved.is_err();
    // The ID is what finds a stored sign-in, so it stays where ob can read it.
    let (id, kept) = match saved {
        Ok(facts) if facts.registration.origin != bundled.origin() => {
            return Err(Problem::new(
                Status::Refused,
                CODE,
                format!(
                    "{} is another application, from {}",
                    argument(name),
                    shown(&facts.registration)
                ),
            )
            .hint(format!(
                "ob runtime register <name> {} keeps it under another name; then ob runtime remove {name}",
                argument(name)
            )));
        }
        Ok(facts) => {
            let saved = &facts.registration;
            if saved.digest != digest {
                if let Some(whole) = whole.filter(|_| !agreed(&saved.digest)) {
                    let differences = differences(&whole, &document.as_bytes());
                    return Ok(Restored::Differs(saved.digest.clone(), differences));
                }
                let versions = [&saved.claims, &Claims::of(&document)].map(|claims| {
                    let version = claims.version.as_deref().unwrap_or("(none)");
                    text::visible(version).into_owned()
                });
                warnings.push(Warning::new(format!(
                    "this ob comes with another document than the saved one: version {} and not {}",
                    versions[1], versions[0]
                )));
            }
            (facts.registration.id, facts.exposures)
        }
        Err(Unreadable::Missing) => (random_id()?, vec![]),
        Err(Unreadable::Invalid) => {
            let id = match store.identity(name) {
                Ok(Some((id, Some(origin)))) if origin == bundled.origin() => {
                    store.twin(name, &id)?.is_none().then_some(id)
                }
                // As far as it can be read it is a person's own.
                Ok(Some((_, Some(_)))) => {
                    return Err(Problem::new(
                        Status::Refused,
                        CODE,
                        format!(
                            "{} is another application, and its registration is damaged",
                            argument(name)
                        ),
                    )
                    .hint(format!("ob runtime remove {name} removes it")));
                }
                Err(unread @ Unreadable::Io(_)) => return Err(unreadable(&store, name, unread)),
                _ => None,
            };
            (id.map_or_else(random_id, Ok)?, vec![])
        }
        Err(unread) => return Err(unreadable(&store, name, unread)),
    };
    let mut exposures = Vec::new();
    for new in initial.iter().filter(|new| !kept.contains(new)) {
        match kept.iter().find(|own| own.address.overlaps(&new.address)) {
            // The person gave the application another command there.
            Some(own) => warnings.push(Warning::new(format!(
                "left out ob {}, since ob {} leads to {}",
                new.address,
                own.address,
                leads(own.operation.as_deref(), name)
            ))),
            None => exposures.push(new.clone()),
        }
    }
    let accepted = accepted(&store, &exposures, Some((name, &kept))).map_err(|problem| {
        problem.hint(format!(
            "ob runtime restore {name} --at <path> gives it another command"
        ))
    })?;
    warnings.extend(accepted);
    if damaged {
        let aside = store.set_aside(name)?;
        let mut said = format!("kept the damaged file as {}", folder::shown(&aside));
        let mut hints = vec![];
        if lost {
            said.push_str(". Other commands it gave the application are not restored");
            hints.push(
                "ob context list shows what is stored, also for a registration that is gone".into(),
            );
        }
        warnings.push(Warning::new(said).hints(hints));
    }
    exposures.extend(kept);
    let facts = Facts {
        registration: Registration::new(
            id,
            name.to_owned(),
            &document,
            bundled.origin(),
            utc(SystemTime::now()),
        ),
        exposures,
    };
    store.save(&facts, &document.as_bytes())?;
    let answer = if json {
        Answer::report("application", report(&facts))
    } else {
        Answer::text(format!("{}\n", argument(name)))
    };
    Ok(Restored::Done(
        answer
            .summary(format!(
                "restored {name} as it comes with this ob; its commands: {}",
                commands(&facts.exposures)
            ))
            .done(format!("application {name} was restored"))
            .warnings(warnings),
    ))
}
/// What a person looks at first when one document is to take the place of
/// another: its version, its operations, and which other parts differ.
fn differences(old: &[u8], new: &[u8]) -> Vec<String> {
    let read = |text: &[u8]| -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_slice(text).unwrap_or_default()
    };
    let (old, new) = (read(old), read(new));
    let mut found = Vec::new();
    let version = |document: &serde_json::Map<String, serde_json::Value>| {
        let version = document.get("version").and_then(|version| version.as_str());
        version.map_or("(none)".to_owned(), |version| {
            text::visible(version).into_owned()
        })
    };
    if old.get("version") != new.get("version") {
        found.push(format!(
            "version {} instead of {}",
            version(&new),
            version(&old)
        ));
    }
    let none = serde_json::Map::new();
    let operations = |document: &serde_json::Map<String, serde_json::Value>| {
        let operations = document.get("operations").and_then(|part| part.as_object());
        operations.unwrap_or(&none).clone()
    };
    let (was, is) = (operations(&old), operations(&new));
    let named = |key: &String| text::visible(&crate::json::quoted(key)).into_owned();
    found.extend(
        (is.keys().filter(|key| !was.contains_key(*key)))
            .map(|key| format!("adds the operation {}", named(key))),
    );
    found.extend(
        (was.keys().filter(|key| !is.contains_key(*key)))
            .map(|key| format!("has no operation {}", named(key))),
    );
    found.extend(
        (is.iter()
            .filter(|(key, value)| was.get(*key).is_some_and(|old| old != *value)))
        .map(|(key, _)| format!("changes the operation {}", named(key))),
    );
    let mut parts: Vec<_> = (old.keys().chain(new.keys()))
        .filter(|part| !matches!(&***part, "version" | "operations"))
        .filter(|part| old.get(*part) != new.get(*part))
        .map(named)
        .collect();
    parts.sort();
    parts.dedup();
    if !parts.is_empty() {
        found.push(format!("changes {}", text::series(&parts, "and")));
    }
    if found.is_empty() {
        found.push("says the same in other bytes".into());
    }
    found
}

/// What a command leads to: one operation, or every one of an application.
pub(super) fn leads(operation: Option<&str>, name: &str) -> String {
    let application = argument(name);
    match operation {
        Some(key) => {
            let key = crate::json::quoted(key);
            format!("{} of {application}", text::visible(&key))
        }
        None => format!("every operation of {application}"),
    }
}
fn commands(exposures: &[Exposure<Path>]) -> String {
    if exposures.is_empty() {
        return "(none)".into();
    }
    let paths: Vec<_> = (exposures.iter())
        .map(|exposure| exposure.address.to_string())
        .collect();
    paths.join(", ")
}
pub(in crate::install) fn list(json: bool) -> Result<Answer> {
    let mut rows = vec![
        ["NAME", "CALLS ITSELF", "COMMANDS", "ORIGIN", "REGISTERED"]
            .map(String::from)
            .to_vec(),
    ];
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    if let Some(store) = Store::read()? {
        let all = store.all(|path| {
            warnings.push(
                Warning::new(format!(
                    "ignored {}: its name is not an application's, so ob did not write it",
                    folder::shown(&path)
                ))
                .hints(vec!["move that file out of the directory".into()]),
            );
        })?;
        for (name, facts) in all {
            match facts {
                Ok(facts) if json => entries.push(report(&facts)),
                Ok(facts) => rows.push(vec![
                    name,
                    title(&facts.registration).unwrap_or_else(|| "(unnamed)".into()),
                    commands(&facts.exposures),
                    shown(&facts.registration),
                    facts.registration.registered,
                ]),
                Err(unread) => warnings.push(
                    Warning::new(format!(
                        "skipped application {name}: {}",
                        unread.reason(&store.path(&name))
                    ))
                    .hints(repairs(&name, unread)),
                ),
            }
        }
    }
    let answer = if json {
        Answer::report("applications", Json::Array(entries))
    } else {
        Answer::text(table(&rows, &[3, 3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}

pub(in crate::install) fn show(args: &ArgMatches, json: bool) -> Result<Answer> {
    let name = arg(args, "name")?;
    let store = Store::read()?.ok_or_else(|| absent(&argument(name)))?;
    if !names::shaped(name) {
        return Err(absent(&argument(name)));
    }
    let (facts, _) = (store.document(name)).map_err(|unread| unreadable(&store, name, unread))?;
    if json {
        return Ok(Answer::report("application", report(&facts)));
    }
    let registration = &facts.registration;
    let mut rows = vec![
        ("name", registration.name.clone()),
        (
            "calls itself",
            title(registration).unwrap_or_else(|| "(unnamed)".into()),
        ),
        ("origin", shown(registration)),
        ("digest", registration.digest.clone()),
        ("registered", registration.registered.clone()),
        ("id", registration.id.clone()),
    ];
    for exposure in &facts.exposures {
        let operation = match &exposure.operation {
            Some(key) => text::visible(&crate::json::quoted(key)).into_owned(),
            None => "every operation".into(),
        };
        rows.push(("command", format!("ob {} ({operation})", exposure.address)));
    }
    let rows: Vec<_> = (rows.into_iter())
        .map(|(what, value)| vec![what.to_owned(), value])
        .collect();
    Ok(Answer::text(table(&rows, &[3])))
}

pub(in crate::install) fn remove(args: &ArgMatches) -> Result<Answer> {
    let name = arg(args, "name")?;
    let nothing = || {
        Ok(Answer::text(String::new()).summary(format!(
            "already absent: application {}",
            text::visible(name)
        )))
    };
    if !names::shaped(name) || Store::read()?.is_none() {
        return nothing();
    }
    let store = Store::write()?;
    let id = match store.id(name) {
        Ok(id) => id,
        Err(Unreadable::Missing) => return nothing(),
        // The file may be whole. Once it can be opened, ob can tell what is
        // stored for the application.
        Err(unread @ (Unreadable::Exposed(_) | Unreadable::Io(_))) => {
            return Err(unreadable(&store, name, unread));
        }
        Err(_) => None,
    };
    let twin = match &id {
        Some(id) => store.twin(name, id)?,
        None => None,
    };
    let key = id.filter(|_| twin.is_none()).map(|id| super::key_of(&id));
    // A record in the context store that ob cannot read may not say its
    // source, and the document does.
    let sources = match store.document(name) {
        Ok((_, document)) => source_keys(&document),
        Err(unread @ Unreadable::Io(_)) => return Err(unreadable(&store, name, unread)),
        Err(_) => vec![],
    };
    let forget = || match &key {
        Some(key) => crate::service::forget(key, &sources),
        None => Ok(0),
    };
    // The record goes last, so a failure leaves an application that can be
    // removed again.
    let mut forgotten = forget()?;
    store.remove(name)?;
    let mut warnings = Vec::new();
    // A call that ended meanwhile may have stored what it was given. From
    // here on none does, since the application is gone.
    match forget() {
        Ok(more) => forgotten += more,
        Err(problem) => warnings.push(
            Warning::new(format!(
                "context stored for {name} meanwhile was not removed: {}",
                problem.message
            ))
            .hints(vec!["ob context list shows what is stored".into()]),
        ),
    }
    if key.is_none() {
        let why = match twin {
            Some(twin) => format!("application {twin} has the same ID"),
            None => format!("ob could not read the registration of {name}"),
        };
        warnings.push(
            Warning::new(format!("{why}, so any context stored for it stays"))
                .hints(vec!["ob context list shows what is stored".into()]),
        );
    }
    let mut summary = format!("removed application {name}");
    if forgotten > 0 {
        summary.push_str(" and the context stored for it");
    }
    Ok(Answer::text(String::new())
        .summary(summary)
        .warnings(warnings))
}
fn source_keys(document: &[u8]) -> Vec<String> {
    (crate::document_limits::document(document).ok())
        .and_then(|document| {
            let sources = document.value().get("sources")?.to_owned();
            Some(
                (sources.view().members()?)
                    .filter_map(|member| Some(member.name.as_str()?.into_owned()))
                    .collect(),
            )
        })
        .unwrap_or_default()
}

/// What the document calls itself, quoted, since it is only its own claim.
pub(super) fn title(registration: &Registration) -> Option<String> {
    let claims = &registration.claims;
    let name = crate::json::quoted(claims.name.as_deref()?);
    Some(match &claims.version {
        Some(version) => format!("{} {}", text::visible(&name), text::visible(version)),
        None => text::visible(&name).into_owned(),
    })
}
fn shown(registration: &Registration) -> String {
    match &registration.origin {
        Origin::File { location } => text::visible(location).into_owned(),
        Origin::Url {
            location,
            served_by,
            shortened,
        } => {
            let mut shown = text::visible(location).into_owned();
            if *shortened {
                shown.push_str(" (its query is left out)");
            }
            if let Some(served_by) = served_by {
                shown.push_str(&format!(", served by {}", text::visible(served_by)));
            }
            shown
        }
        Origin::Bundled { name, distribution } => {
            let from = if bundled::current(registration) {
                "this ob".into()
            } else if distribution == bundled::DISTRIBUTION {
                "another version of ob".into()
            } else {
                text::visible(distribution)
            };
            format!("{from}, as {}", text::visible(name))
        }
        Origin::Piped => "a pipe".into(),
    }
}
fn report(facts: &Facts) -> Json {
    let registration = &facts.registration;
    let claims = &registration.claims;
    let claims = [("name", &claims.name), ("version", &claims.version)];
    let origin = match &registration.origin {
        Origin::File { location } => vec![
            ("type", Json::string("file")),
            ("location", Json::string(location)),
        ],
        Origin::Url {
            location,
            served_by,
            shortened,
        } => {
            let mut origin = vec![
                ("type", Json::string("url")),
                ("location", Json::string(location)),
            ];
            if let Some(served_by) = served_by {
                origin.push(("servedBy", Json::string(served_by)));
            }
            if *shortened {
                origin.push(("shortened", Json::Bool(true)));
            }
            origin
        }
        Origin::Bundled { name, distribution } => vec![
            ("type", Json::string("bundled")),
            ("name", Json::string(name)),
            ("distribution", Json::string(distribution)),
            ("current", Json::Bool(bundled::current(registration))),
        ],
        Origin::Piped => vec![("type", Json::string("piped"))],
    };
    Json::Object(vec![
        ("name", Json::string(&registration.name)),
        ("id", Json::string(&registration.id)),
        (
            "claims",
            Json::Object(
                (claims.into_iter())
                    .filter_map(|(member, claim)| Some((member, Json::string(claim.as_ref()?))))
                    .collect(),
            ),
        ),
        ("origin", Json::Object(origin)),
        ("fetched", Json::Bool(registration.origin.fetched())),
        ("digest", Json::string(&registration.digest)),
        ("registered", Json::string(&registration.registered)),
        (
            "commands",
            Json::Array(
                (facts.exposures.iter())
                    .map(|exposure| {
                        let path = exposure.address.to_string();
                        let mut members = vec![("path", Json::string(path))];
                        if let Some(operation) = &exposure.operation {
                            members.push(("operation", Json::string(operation)));
                        }
                        Json::Object(members)
                    })
                    .collect(),
            ),
        ),
    ])
}

fn random_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| trouble(format!("cannot make an ID for the application: {e}")))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
/// A time as RFC 3339 writes it in UTC, to the second.
fn utc(time: SystemTime) -> String {
    let seconds = (time.duration_since(UNIX_EPOCH)).map_or(0, |since| since.as_secs());
    let (mut days, second) = (seconds / 86_400, seconds % 86_400);
    let leap =
        |year: u64| year.is_multiple_of(4) && !year.is_multiple_of(100) || year.is_multiple_of(400);
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    format!(
        "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}Z",
        days + 1,
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

#[cfg(test)]
#[test]
fn a_time_is_written_as_rfc_3339_does() {
    for (seconds, written) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_782_399, "2000-02-28T23:59:59Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (1_798_761_599, "2026-12-31T23:59:59Z"),
        (1_798_761_600, "2027-01-01T00:00:00Z"),
        (4_107_542_400, "2100-03-01T00:00:00Z"),
    ] {
        let time = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        assert_eq!(utc(time), written);
    }
}
