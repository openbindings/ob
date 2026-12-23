//! `ob runtime register`, `list`, `show`, `remove`, `expose`, `unexpose` and
//! `restore`.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, bundled,
    exposure::{Conflict, Exposure, conflicts},
    names, origin,
    paths::Path,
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
    if bundled::named(name).is_some() {
        return Err(Problem::new(
            Status::Refused,
            CODE,
            format!("ob keeps the name {name} for the application that comes with it"),
        )
        .hint(format!(
            "register this one under another name; ob runtime restore {name} brings that one"
        )));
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
        accepted(&store, &exposures, None, None)?;
    } else {
        fits(&[], &exposures, None)?;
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
            origin(given, &loaded),
            utc(SystemTime::now()),
        ),
        exposures,
    };
    let store = Store::write()?;
    free(&store, name)?;
    let mut warnings = accepted(&store, &facts.exposures, None, None)?;
    store.save(&facts, &document.as_bytes())?;
    warnings.extend(kind_data.map(Warning::new));
    let registration = &facts.registration;
    let mut summary = format!("registered {name} from {}", shown(&registration.origin));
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

/// The path `--at` gives.
fn path(args: &ArgMatches, command: &str) -> Result<Path> {
    Path::read(arg(args, "at")?)
        .map_err(|refusal| uncoded(refusal).hint(format!("ob {command} --help shows the syntax")))
}
/// Refuses new commands that could not stand beside all others, and warns of
/// a registration that may have the same ones, where ob cannot tell. With
/// `replaced`, one registration has only those commands and not its saved ones.
/// `bundled` names the application that comes with ob they are for, if any.
fn accepted(
    store: &Store,
    proposed: &[Exposure<Path>],
    replaced: Option<(&str, &[Exposure<Path>])>,
    bundled: Option<&str>,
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
    fits(&all, proposed, bundled)?;
    Ok(warnings)
}
fn fits(
    all: &[(String, Vec<Exposure<Path>>)],
    proposed: &[Exposure<Path>],
    bundled: Option<&str>,
) -> Result<()> {
    let every: Vec<_> = all.iter().flat_map(|(_, exposures)| exposures).collect();
    let keeper = |path: &Path| bundled::keeper(path).filter(|keeper| Some(keeper.name) != bundled);
    let reserved = |path: &Path| path.reserved() || keeper(path).is_some();
    let found = conflicts(&every, reserved, proposed);
    let Some(first) = found.first() else {
        return Ok(());
    };
    let refused = |message: String| Problem::new(Status::Refused, CODE, message);
    Err(match first {
        Conflict::Reserved(path) => refused(match keeper(path) {
            Some(keeper) => format!(
                "ob keeps ob {path} for {}, which comes with it",
                argument(keeper.name)
            ),
            None => format!(
                "{path} cannot lead to an application: ob keeps the word {} for itself",
                path.words()[0]
            ),
        })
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
        let bundled = match &facts.registration.origin {
            Origin::Bundled { name } => Some(&**name),
            _ => None,
        };
        warnings.extend(accepted(&store, proposed, None, bundled)?);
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
/// with, in one rename. It reads no document but its own, and calls nothing.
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
    let document = bundled.document();
    let mut exposures = bundled.exposures();
    let store = Store::write()?;
    let mut damaged = false;
    // The ID is what finds a stored sign-in, so it stays where ob can read it.
    let (id, kept) = match store.facts(name) {
        Ok(facts) if facts.registration.origin == bundled.origin() => {
            let mut kept = facts.exposures;
            kept.retain(|exposure| !exposures.contains(exposure));
            (facts.registration.id, kept)
        }
        Ok(facts) => {
            let from = shown(&facts.registration.origin);
            return Err(Problem::new(
                Status::Refused,
                CODE,
                format!("{} is another application, from {from}", argument(name)),
            )
            .hint(format!(
                "ob runtime register <name> {} keeps it under another name; then ob runtime remove {name}",
                argument(name)
            )));
        }
        Err(Unreadable::Missing) => (random_id()?, vec![]),
        Err(Unreadable::Invalid | Unreadable::Io(_)) => {
            damaged = true;
            (random_id()?, vec![])
        }
        Err(unread) => return Err(unreadable(&store, name, unread)),
    };
    let mut warnings = accepted(&store, &exposures, Some((name, &kept)), Some(name))?;
    if damaged {
        let aside = store.set_aside(name)?;
        warnings.push(
            Warning::new(format!(
                "kept the file ob could not read as {}",
                folder::shown(&aside)
            ))
            .hints(vec![
                "ob context list shows what was stored for a registration that is gone".into(),
            ]),
        );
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
    Ok(answer
        .summary(format!(
            "restored {name} as it comes with this ob, with ob {}",
            commands(&facts.exposures)
        ))
        .done(format!("application {name} was restored"))
        .warnings(warnings))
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
                    shown(&facts.registration.origin),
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
        ("origin", shown(&registration.origin)),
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
        // Closing the file is all it needs, and then ob can tell what is
        // stored for the application.
        Err(unread @ Unreadable::Exposed(_)) => return Err(unreadable(&store, name, unread)),
        Err(_) => None,
    };
    let twin = match &id {
        Some(id) => store.twin(name, id)?,
        None => None,
    };
    let key = id.filter(|_| twin.is_none()).map(|id| super::key_of(&id));
    // A record in the context store that ob cannot read may not say its
    // source, and the document does.
    let sources = (store.document(name)).map_or(vec![], |(_, document)| source_keys(&document));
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
fn shown(origin: &Origin) -> String {
    match origin {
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
        Origin::Bundled { name } => format!("ob itself, as {}", text::visible(name)),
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
        Origin::Bundled { name } => vec![
            ("type", Json::string("bundled")),
            ("name", Json::string(name)),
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
