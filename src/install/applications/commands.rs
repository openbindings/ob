//! `ob runtime register`, `list`, `show` and `remove`.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, names, origin, repairs, trouble,
    unreadable,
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
    // Before the document is read, and again once no other ob can write.
    if let Some(store) = Store::read()? {
        free(&store, name)?;
    }
    let given = arg(args, "obi")?;
    let (document, loaded) = read::document(given, REGISTER, OBI, None, warnings)?;
    let validate = read::validate(given, OBI);
    let kind_data = crate::validate::kind_data_warning(given, &document, &loaded, &validate)
        .map_err(|e| trouble(crate::obi::reason(&e)))?;
    let registration = Registration::new(
        random_id()?,
        name.to_owned(),
        &document,
        origin(given, &loaded),
        utc(SystemTime::now()),
    );
    let store = Store::write()?;
    free(&store, name)?;
    store.save(&registration, &document.as_bytes())?;
    let mut summary = format!("registered {name} from {}", shown(&registration.origin));
    if let Some(title) = title(&registration) {
        summary.push_str(&format!("; it calls itself {title}"));
    }
    let answer = if json {
        Answer::report("application", report(&registration))
    } else {
        Answer::text(format!("{}\n", argument(name)))
    };
    Ok(answer
        .summary(summary)
        .done(format!("application {name} was registered"))
        .warnings(kind_data.map(Warning::new).into_iter().collect()))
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

pub(in crate::install) fn list(json: bool) -> Result<Answer> {
    let mut rows = vec![
        ["NAME", "CALLS ITSELF", "ORIGIN", "REGISTERED"]
            .map(String::from)
            .to_vec(),
    ];
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    if let Some(store) = Store::read()? {
        let names = store.names(|path| {
            warnings.push(
                Warning::new(format!(
                    "ignored {}: its name is not an application's, so ob did not write it",
                    folder::shown(&path)
                ))
                .hints(vec!["move that file out of the directory".into()]),
            );
        })?;
        for name in names {
            match store.facts(&name) {
                Ok(registration) if json => entries.push(report(&registration)),
                Ok(registration) => rows.push(vec![
                    name,
                    title(&registration).unwrap_or_else(|| "(unnamed)".into()),
                    shown(&registration.origin),
                    registration.registered.clone(),
                ]),
                Err(Unreadable::Missing) => {}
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
        Answer::text(table(&rows, &[3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}

pub(in crate::install) fn show(args: &ArgMatches, json: bool) -> Result<Answer> {
    let name = arg(args, "name")?;
    let store = Store::read()?.ok_or_else(|| absent(&argument(name)))?;
    if !names::shaped(name) {
        return Err(absent(&argument(name)));
    }
    let (registration, _) =
        (store.document(name)).map_err(|unread| unreadable(&store, name, unread))?;
    if json {
        return Ok(Answer::report("application", report(&registration)));
    }
    let rows = [
        ("name", registration.name.clone()),
        (
            "calls itself",
            title(&registration).unwrap_or_else(|| "(unnamed)".into()),
        ),
        ("origin", shown(&registration.origin)),
        ("digest", registration.digest.clone()),
        ("registered", registration.registered.clone()),
        ("id", registration.id.clone()),
    ]
    .map(|(what, value)| vec![what.to_owned(), value]);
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
    let sources = match store.document(name) {
        Ok((registration, document)) => {
            let sources = source_keys(&document);
            Some((super::key_of(&registration), sources))
        }
        Err(Unreadable::Missing) => return nothing(),
        // Closing the file is all it needs, and then ob can tell what is
        // stored for the application.
        Err(unread @ Unreadable::Exposed(_)) => return Err(unreadable(&store, name, unread)),
        Err(_) => None,
    };
    let forget = || match &sources {
        Some((key, sources)) => crate::service::forget(key, sources),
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
    if sources.is_none() {
        warnings.push(
            Warning::new(format!(
                "ob could not read the registration of {name}, so any context stored for it stays"
            ))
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
fn title(registration: &Registration) -> Option<String> {
    let claims = &registration.claims;
    let name = crate::json::quoted(claims.name.as_deref()?);
    Some(match &claims.version {
        Some(version) => format!("{} {}", text::visible(&name), text::visible(version)),
        None => text::visible(&name).into_owned(),
    })
}
fn shown(origin: &Origin) -> String {
    match origin {
        Origin::File { location } | Origin::Url { location } => {
            text::visible(location).into_owned()
        }
        Origin::Unknown => "(unknown)".into(),
    }
}
fn report(registration: &Registration) -> Json {
    let claims = &registration.claims;
    let claims = [("name", &claims.name), ("version", &claims.version)];
    let origin = match &registration.origin {
        Origin::File { location } => vec![
            ("type", Json::string("file")),
            ("location", Json::string(location)),
        ],
        Origin::Url { location } => vec![
            ("type", Json::string("url")),
            ("location", Json::string(location)),
        ],
        Origin::Unknown => vec![("type", Json::string("unknown"))],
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
