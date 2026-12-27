//! `ob runtime register`, `list`, `show`, `describe`, `remove`, `expose`,
//! `unexpose` and `restore`.
use super::{
    CODE, Origin, Registration, Result, Store, absent, argument, bundled,
    exposure::{Address, Conflict, Exposure, conflicts},
    former::{self, Former, New},
    names, operations, origin, own,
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
        read, shortcuts, table, uncoded,
    },
    json::Json,
    obi::Problem,
    output::{Warning, Warnings},
    text,
};
use clap::ArgMatches;
use openbindings::ConformantDocument;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// Why ob made no change.
pub(super) enum Stopped {
    /// Every reason found. A command says the first, and a call of the
    /// runtime's own operation gives them all.
    Refused(Vec<Reason>),
    Failed(Problem),
}
pub(super) struct Reason {
    /// For a program that calls the runtime.
    pub code: &'static str,
    /// The interface, and the path of ob, that stand in the way.
    pub interface: Option<String>,
    pub address: Option<String>,
    pub problem: Problem,
}
impl Reason {
    pub fn of(code: &'static str, problem: Problem) -> Self {
        Self {
            code,
            interface: None,
            address: None,
            problem,
        }
    }
    /// With what goes on after all: an option for whoever gave the
    /// command, and a member of the input for a program that called the operation.
    pub fn told(mut self, option: bool) -> Self {
        let on = match (self.code, option) {
            (USED_BEFORE, true) => {
                "the same command with --reuse goes on. Another path avoids this"
            }
            (USED_BEFORE, false) => "the same call with \"reuse\": true goes on",
            (KEPT, true) => "--at takes a path that starts with another word",
            (KEPT, false) => "give an address that starts with another word",
            _ => return self,
        };
        self.problem.hints.insert(0, on.into());
        self
    }
}
/// The codes of refusals whose way out has a name of its own in a command.
const USED_BEFORE: &str = "address-used-before";
const KEPT: &str = "address-not-allowed";

impl Stopped {
    /// One reason, which concerns `interface`.
    pub fn by(code: &'static str, interface: &str, problem: Problem) -> Self {
        Self::Refused(vec![Reason {
            interface: Some(interface.to_owned()),
            ..Reason::of(code, problem)
        }])
    }
    /// By a record that ob must leave as it is.
    fn unusable(store: &Store, name: &str, unread: Unreadable) -> Self {
        Self::by("record-not-usable", name, unreadable(store, name, unread))
    }
}
impl From<Problem> for Stopped {
    fn from(problem: Problem) -> Self {
        Self::Failed(problem)
    }
}
impl From<Stopped> for Problem {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::Failed(problem) => problem,
            Stopped::Refused(reasons) => {
                let first = reasons.into_iter().next();
                first.expect("a refusal has a reason").told(true).problem
            }
        }
    }
}
type Change<T> = std::result::Result<T, Stopped>;
/// What a command says that calls the runtime's own operation.
type Called = std::result::Result<Answer, own::Unanswered>;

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
    let origin = origin(given, &loaded)?;
    let (facts, mut warnings) = asking(args, |agreed| {
        keep(name, &document, origin.clone(), exposures.clone(), agreed)
    })?;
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
        Answer::report("interface", report(&facts))
    } else {
        Answer::text(format!("{}\n", argument(name)))
    };
    Ok(answer
        .summary(summary)
        .done(format!("interface {name} was registered"))
        .warnings(warnings))
}
/// Saves a new registration, unless its name or a path of it is taken.
pub(super) fn keep(
    name: &str,
    document: &ConformantDocument,
    origin: Origin,
    exposures: Vec<Exposure<Path>>,
    agreed: Agreed<'_>,
) -> Change<(Facts, Vec<Warning>)> {
    let now = utc(SystemTime::now());
    let registration = Registration::new(random_id()?, name.to_owned(), document, origin, now);
    let facts = Facts {
        registration,
        exposures,
    };
    let store = Store::write()?;
    free(&store, name)?;
    let warnings = accepted(&store, &facts.exposures, None)?;
    let registration = &facts.registration;
    let new = New {
        registration,
        document,
    };
    let former = settled(&store, &new, &facts.exposures, agreed)?;
    store.save(&facts, &document.as_bytes())?;
    forget(&store, former);
    Ok((facts, warnings))
}

/// Whether a person agreed to this reason to ask.
pub(super) type Agreed<'a> = &'a dyn Fn(&str) -> bool;
/// Does `act` with the answer of `--reuse` or of a person, who is asked where
/// ob may ask. No lock is held while they read, so a yes is for what they were
/// shown.
fn asking<T>(args: &ArgMatches, act: impl Fn(Agreed<'_>) -> Change<T>) -> Change<T> {
    let reuse = args.get_flag("reuse");
    let shown = RefCell::new(None);
    let first = act(&|why| {
        shown.replace((!reuse).then(|| why.to_owned()));
        reuse
    });
    let may_ask = || !args.get_flag("no-input") && crate::service::prompt::interactive();
    match shown.take().filter(|_| may_ask()) {
        Some(why) if crate::service::ask(&format!("{why}. Go on? [y/N] "))? => {
            act(&|now| now == why)
        }
        _ => first,
    }
}
/// Refuses paths where a call that was saved for another interface could
/// reach this one, unless a person agreed. Gives the records of old paths that
/// are left once the new ones are saved, if they are others than before.
fn settled(
    store: &Store,
    new: &New<'_>,
    paths: &[Exposure<Path>],
    agreed: Agreed<'_>,
) -> Change<Option<Vec<Former>>> {
    let Some(first) = paths.first() else {
        return Ok(None);
    };
    let (why, left, repair) = match store.former() {
        Ok(all) => {
            let (why, left) = former::concerned(&all, new, paths);
            (why, (left != all).then_some(left), None)
        }
        Err(unread) => {
            let interface = argument(&new.registration.name);
            let why = format!(
                "ob cannot tell whether a saved call could now reach {interface}: {}",
                unusable_paths(store, &unread)
            );
            (Some(why), None, forgetting(store, &unread))
        }
    };
    let Some(why) = why.filter(|why| !agreed(why)) else {
        return Ok(left);
    };
    let mut problem = Problem::new(
        Status::Refused,
        CODE,
        format!("{why}, and nothing was changed"),
    );
    problem.hints.extend(repair);
    Err(Stopped::Refused(vec![Reason {
        address: Some(first.address.to_string()),
        ..Reason::of(USED_BEFORE, problem)
    }]))
}
/// The registration is saved by now, and an old path that stays on record only
/// makes ob ask once more, so a failure here is none of the command.
fn forget(store: &super::store::Writing, left: Option<Vec<Former>>) {
    _ = left.map(|left| store.save_former(left));
}
/// Why ob does not know which paths interfaces gave up.
fn unusable_paths(store: &Store, unread: &Unreadable) -> String {
    let path = store.former_paths();
    match unread {
        Unreadable::Invalid => format!("{} is damaged", folder::shown(&path)),
        unread => unread.reason(&path),
    }
}
fn forgetting(store: &Store, unread: &Unreadable) -> Option<String> {
    let path = store.former_paths();
    matches!(unread, Unreadable::Invalid).then(|| {
        let path = text::shell(&path.to_string_lossy()).into_owned();
        format!("rm {path} makes ob forget every path that was given up")
    })
}
/// Notes the paths that an interface is about to give up. What stands in
/// the way of that is for a person to know, and keeps no path in place.
fn give_up(
    store: &super::store::Writing,
    facts: &Facts,
    paths: &[Exposure<Path>],
    document: &[u8],
) -> Option<Warning> {
    if paths.is_empty() {
        return None;
    }
    let document = (facts.registration.is_of(document))
        .then(|| operations::conformant(document))
        .flatten();
    let now = utc(SystemTime::now());
    let given = commands(paths);
    let (why, hint) = match store.former() {
        Ok(all) => {
            let (new, many) = former::given_up(facts, paths, document.as_ref(), &now);
            match store.save_former(former::with(all, new)) {
                Err(problem) => (problem.message, None),
                Ok(()) => {
                    return many.then(|| {
                        Warning::new(format!(
                            "ob did not note which operations {given} led to, since their names are too many. It will ask before another document gets the path"
                        ))
                    });
                }
            }
        }
        Err(unread) => (unusable_paths(store, &unread), forgetting(store, &unread)),
    };
    let warning = Warning::new(format!(
        "ob will not ask before another interface gets the path {given}, where a saved call could reach it: {why}"
    ));
    Some(warning.hints(hint.into_iter().collect()))
}
pub(super) fn free(store: &Store, name: &str) -> Change<()> {
    if !store.holds(name)? {
        return Ok(());
    }
    let taken = Problem::new(
        Status::Refused,
        CODE,
        format!("an interface is already registered as {name}"),
    )
    .hint(format!(
        "register this one under another name; or ob runtime update {name} <obi> reviews it as a new version of that one"
    ));
    Err(Stopped::by("name-taken", name, taken))
}

/// Warns of an interface that a person could take for one that comes with
/// ob, because of its name or a command. Either is anyone's to use.
pub(super) fn mistaken(
    registration: &Registration,
    exposures: &[Exposure<Path>],
) -> Option<Warning> {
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
        "{} is not the interface {} that comes with ob, which uses {what} too",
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
) -> Change<Vec<Warning>> {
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
                    "cannot tell whether the registered interface {name} has the same command: {}",
                    unread.reason(&store.path(&name))
                ))
                .hints(repairs(store, &name, unread)),
            ),
            Err(_) => {}
        }
    }
    fits(&all, proposed)?;
    let firsts: BTreeSet<_> = (proposed.iter())
        .map(|exposure| exposure.address.words()[0].as_str())
        .collect();
    warnings.extend(firsts.into_iter().filter_map(shortcuts::passed));
    Ok(warnings)
}
fn fits(all: &[(String, Vec<Exposure<Path>>)], proposed: &[Exposure<Path>]) -> Change<()> {
    let every: Vec<_> = all.iter().flat_map(|(_, exposures)| exposures).collect();
    let found = conflicts(&every, Path::reserved, proposed);
    if found.is_empty() {
        return Ok(());
    }
    let refused = |message: String| Problem::new(Status::Refused, CODE, message);
    let reason = |conflict: &Conflict<'_, Path>| match conflict {
        Conflict::Reserved(path) => Reason {
            address: Some(path.to_string()),
            ..Reason::of(
                KEPT,
                refused(format!(
                    "{path} cannot lead to a registered interface: ob keeps the word {} for itself",
                    path.words()[0]
                )),
            )
        },
        Conflict::Overlaps(path, other) => {
            let holds =
                |(_, held): &&(String, Vec<_>)| held.iter().any(|e| std::ptr::eq(e, *other));
            let holder = all.iter().find(holds).map_or("", |(name, _)| name);
            let taken = &other.address;
            let leads = leads(other.operation.as_deref(), holder);
            let problem = refused(if *path == taken {
                format!("ob {path} is taken: it leads to {leads}")
            } else {
                format!("ob {path} cannot stand beside ob {taken}, which leads to {leads}")
            })
            .hint(format!(
                "ob runtime unexpose {holder} --at {} frees the path",
                text::shell(&taken.to_string())
            ));
            Reason {
                code: "address-taken",
                interface: Some(holder.to_owned()),
                address: Some(taken.to_string()),
                problem,
            }
        }
    };
    Err(Stopped::Refused(found.iter().map(reason).collect()))
}

/// Reads one interface for a change, held against every other writer.
fn changing(
    name: &str,
    read: impl Fn(&Store, &str) -> Record<(Facts, Vec<u8>)>,
) -> Change<(super::store::Writing, Facts, Vec<u8>)> {
    let missing = || Stopped::by("unknown-interface", name, absent(&argument(name)));
    if !names::shaped(name) || Store::read()?.is_none() {
        return Err(missing());
    }
    let store = Store::write()?;
    let (facts, document) = read(&store, name).map_err(|unread| match unread {
        Unreadable::Missing => missing(),
        unread => Stopped::unusable(&store, name, unread),
    })?;
    Ok((store, facts, document))
}
/// The path that a call of the runtime gives.
fn given(path: &str) -> Change<Path> {
    let refused = |why| Stopped::Refused(vec![Reason::of("address-not-valid", uncoded(why))]);
    Path::read(path).map_err(refused)
}

pub(in crate::install) fn expose(args: &ArgMatches, json: bool) -> Result<Answer> {
    let (name, path) = (arg(args, "name")?, path(args, "runtime expose")?);
    let operation = args.get_one::<String>("operation").map(String::as_str);
    let at = path.to_string();
    let (facts, already, warnings) = asking(args, |agreed| exposed(name, &at, operation, agreed))?;
    let command = format!("ob {path}");
    let at = |exposure: &&Exposure<Path>| exposure.address == path;
    let operation = facts.exposures.iter().find(at);
    let leads = leads(operation.and_then(|it| it.operation.as_deref()), name);
    let answer = if json {
        Answer::report("interface", report(&facts))
    } else {
        Answer::text(format!("{command}\n"))
    };
    let now = if already { "already" } else { "now" };
    Ok(answer
        .summary(format!("{command} {now} leads to {leads}"))
        .done(format!("{command} was added"))
        .warnings(warnings))
}
/// Gives an interface a command: what it has then, whether it had this one
/// already, and what a person should know.
pub(super) fn exposed(
    name: &str,
    path: &str,
    operation: Option<&str>,
    agreed: Agreed<'_>,
) -> Change<(Facts, bool, Vec<Warning>)> {
    let path = given(path)?;
    let (store, mut facts, bytes) = changing(name, Store::document)?;
    let mut warnings = Vec::new();
    let operation = match operation {
        None => None,
        Some(wanted) => {
            let (key, unavailable) = run::operation(&facts.registration, &bytes, wanted)
                .ok_or_else(|| {
                    let unknown = uncoded(format!(
                        "{} has no operation {}",
                        argument(name),
                        text::visible(&crate::json::quoted(wanted))
                    ))
                    .hint(format!("ob show {} lists them", argument(name)));
                    Stopped::by("unknown-operation", name, unknown)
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
        let document = operations::conformant(&bytes)
            .ok_or_else(|| Stopped::unusable(&store, name, Unreadable::Invalid))?;
        let new = New {
            registration: &facts.registration,
            document: &document,
        };
        let former = settled(&store, &new, proposed, agreed)?;
        facts.exposures.push(exposure);
        store.save(&facts, &bytes)?;
        forget(&store, former);
    }
    Ok((facts, already, warnings))
}

pub(in crate::install) fn unexpose(args: &ArgMatches) -> Called {
    let (name, path) = (arg(args, "name")?, arg(args, "at")?);
    let input = vec![
        ("name", Json::string(name)),
        ("address", Json::string(path)),
    ];
    let removed = own::call("removeExposure", Some(Json::Object(input)))?;
    if let Some(problem) = own::refusal(&removed) {
        return Err(syntax(problem, &removed, "runtime unexpose").into());
    }
    let summary = if removed["outcome"] == "absent" {
        format!("already absent: ob {path} of {}", argument(name))
    } else {
        format!("removed ob {path}; {} stays registered", argument(name))
    };
    Ok(Answer::text(String::new())
        .summary(summary)
        .warnings(own::warnings(&removed)))
}
/// A path that is none is for the command's own page to explain.
fn syntax(problem: Problem, answer: &serde_json::Value, command: &str) -> Problem {
    if answer["problems"][0]["code"] == "address-not-valid" {
        return problem.hint(format!("ob {command} --help shows the syntax"));
    }
    problem
}
/// Takes a command of an interface away: what a person should know. None
/// where it did not have it.
pub(super) fn unexposed(name: &str, path: &str) -> Change<Option<Vec<Warning>>> {
    let path = given(path)?;
    // A damaged document keeps no path from another interface.
    let (store, mut facts, bytes) = changing(name, Store::whatever_follows)?;
    let (gone, stay): (Vec<_>, _) =
        (facts.exposures.drain(..)).partition(|exposure| exposure.address == path);
    facts.exposures = stay;
    if gone.is_empty() {
        return Ok(None);
    }
    let warning = give_up(&store, &facts, &gone, &bytes);
    store.save(&facts, &bytes)?;
    Ok(Some(warning.into_iter().collect()))
}

/// Brings back an interface that comes with ob, and the commands it starts
/// with. It reads no document but its own, and calls nothing.
pub(in crate::install) fn restore(args: &ArgMatches, json: bool) -> Result<Answer> {
    let name = arg(args, "name")?;
    let bundled = bundled::named(name).ok_or_else(|| {
        let names: Vec<_> = bundled::ALL.iter().map(|b| b.name.to_owned()).collect();
        uncoded(format!(
            "no interface {} comes with ob",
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
    let restored = |replace: &dyn Fn(&str) -> bool| {
        asking(args, |agreed| restored(bundled, &initial, replace, agreed))
    };
    let (digest, mut differences) = match restored(&|_| yes)? {
        Restored::Done(back) => return Ok(back.answer(json)),
        Restored::Differs(digest, differences) => (digest, differences),
    };
    let interface = argument(name);
    let differs = format!("this ob comes with another version of {interface}");
    // No lock is held while a person reads, so a yes is for the document they
    // were shown the difference from.
    if !args.get_flag("no-input") && crate::service::prompt::interactive() {
        eprint(&differs, &differences)?;
        // They are said once.
        differences.clear();
        if crate::service::ask("Put it in place of the saved one? [y/N] ")?
            && let Restored::Done(back) = restored(&|now| now == digest)?
        {
            return Ok(back.answer(json));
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
pub(super) fn eprint(line: &str, details: &[String]) -> Result<()> {
    let mut lines = format!("{line}:\n");
    for detail in details {
        lines.push_str(&format!("  {detail}\n"));
    }
    std::io::Write::write_all(&mut crate::output::stderr(), lines.as_bytes())
        .map_err(|e| trouble(crate::obi::reason(&e)))
}

pub(super) enum Restored {
    Done(Box<Back>),
    /// The saved document is whole and another one. It has this digest.
    Differs(String, Vec<String>),
}
/// A restored interface.
pub(super) struct Back {
    pub facts: Facts,
    /// Whether it has the ID it had, and so what is stored for it.
    pub same: bool,
    pub warnings: Vec<Warning>,
}
impl Back {
    fn answer(self, json: bool) -> Answer {
        let name = &self.facts.registration.name;
        let answer = if json {
            Answer::report("interface", report(&self.facts))
        } else {
            Answer::text(format!("{}\n", argument(name)))
        };
        answer
            .summary(format!(
                "restored {name} as it comes with this ob; its commands: {}",
                commands(&self.facts.exposures)
            ))
            .done(format!("interface {name} was restored"))
            .warnings(self.warnings)
    }
}
/// Restores under one lock and with one rename. `agreed` says whether a whole
/// document with a digest may give way to another version, and `reuse` whether
/// a saved call of another interface may reach a command.
pub(super) fn restored(
    bundled: &bundled::Bundled,
    initial: &[Exposure<Path>],
    agreed: impl Fn(&str) -> bool,
    reuse: Agreed<'_>,
) -> Change<Restored> {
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
    let mut whose = Some(false);
    let now = utc(SystemTime::now());
    let mut times = (now.clone(), None);
    // The ID is what finds a stored sign-in, so it stays where ob can read it.
    let (id, kept) = match saved {
        Ok(facts) if facts.registration.origin != bundled.origin() => {
            let another = Problem::new(
                Status::Refused,
                CODE,
                format!(
                    "{} is another interface, from {}",
                    argument(name),
                    shown(&facts.registration)
                ),
            )
            .hint(format!(
                "ob runtime register <name> {} keeps it under another name; then ob runtime remove {name}",
                argument(name)
            ));
            return Err(Stopped::by("name-taken", name, another));
        }
        Ok(facts) => {
            let saved = &facts.registration;
            times = (saved.registered.clone(), saved.updated.clone());
            if saved.digest != digest {
                times.1 = Some(now);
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
            (Some(facts.registration.id), facts.exposures)
        }
        Err(Unreadable::Missing) => (None, vec![]),
        Err(Unreadable::Invalid) => {
            whose = store.is_a_persons(name);
            if whose == Some(true) {
                let another = Problem::new(
                    Status::Refused,
                    CODE,
                    format!(
                        "{} is another interface, and its registration is damaged",
                        argument(name)
                    ),
                )
                .hint(format!("ob runtime remove {name} removes it"));
                return Err(Stopped::by("name-taken", name, another));
            }
            let id = match store.identity(name) {
                Ok(Some((id, Some(origin)))) if origin == bundled.origin() => {
                    store.twin(name, &id)?.is_none().then_some(id)
                }
                Err(unread @ Unreadable::Io(_)) => {
                    return Err(Stopped::unusable(&store, name, unread));
                }
                _ => None,
            };
            (id, vec![])
        }
        Err(unread) => return Err(Stopped::unusable(&store, name, unread)),
    };
    // What ob reads in a damaged line may not be what was saved there.
    let same = id.is_some() && !lost;
    let id = id.map_or_else(random_id, Ok)?;
    let mut exposures = Vec::new();
    for new in initial.iter().filter(|new| !kept.contains(new)) {
        match kept.iter().find(|own| own.address.overlaps(&new.address)) {
            // The person gave the interface another command there.
            Some(own) => warnings.push(Warning::new(format!(
                "left out ob {}, since ob {} leads to {}",
                new.address,
                own.address,
                leads(own.operation.as_deref(), name)
            ))),
            None => exposures.push(new.clone()),
        }
    }
    let accepted =
        accepted(&store, &exposures, Some((name, &kept))).map_err(|stopped| match stopped {
            Stopped::Refused(mut reasons) => {
                let hint =
                    format!("ob runtime restore {name} --at <path> gives it another command");
                for reason in &mut reasons {
                    reason.problem.hints.push(hint.clone());
                }
                Stopped::Refused(reasons)
            }
            failed => failed,
        })?;
    warnings.extend(accepted);
    let (origin, (registered, updated)) = (bundled.origin(), times);
    let mut registration = Registration::new(id, name.to_owned(), &document, origin, registered);
    registration.updated = updated;
    let new = New {
        registration: &registration,
        document: &document,
    };
    let former = settled(&store, &new, &exposures, reuse)?;
    if damaged {
        let aside = store.set_aside(name)?;
        let mut said = format!("kept the damaged file as {}", folder::shown(&aside));
        if whose.is_none() {
            said.push_str(". ob could not tell whose it was, so it may have been your own");
        }
        if lost {
            said.push_str(". Other commands it gave the interface are not restored");
        }
        warnings.push(Warning::new(said));
    }
    exposures.extend(kept);
    let facts = Facts {
        registration,
        exposures,
    };
    store.save(&facts, &document.as_bytes())?;
    forget(&store, former);
    // The ID said whose a stored sign-in is. Without it nobody can tell, so
    // none is used, also where the file was deleted. An ID read from a damaged
    // line may be another one, and then a sign-in is left behind too.
    if lost && crate::service::store::may_hold_for(super::lost) {
        let interface = argument(name);
        warnings.push(
            Warning::new(format!(
                "a sign-in may have to be given again: ob uses none that was stored for an earlier registration of {interface}"
            ))
            .hints(vec![
                format!("ob context set {interface} <source> - stores one"),
                "ob context list shows what is stored, also for a registration that is gone".into(),
            ]),
        );
    }
    Ok(Restored::Done(Box::new(Back {
        facts,
        same,
        warnings,
    })))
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

/// What a command leads to: one operation, or every one of an interface.
pub(super) fn leads(operation: Option<&str>, name: &str) -> String {
    let interface = argument(name);
    match operation {
        Some(key) => {
            let key = crate::json::quoted(key);
            format!("{} of {interface}", text::visible(&key))
        }
        None => format!("every operation of {interface}"),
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
pub(in crate::install) fn list(json: bool) -> Called {
    let listed = own::call("listInterfaces", None)?;
    let mut rows = vec![
        ["NAME", "CALLS ITSELF", "COMMANDS", "ORIGIN", "REGISTERED"]
            .map(String::from)
            .to_vec(),
    ];
    let mut entries = Vec::new();
    for interface in listed["interfaces"].as_array().into_iter().flatten() {
        let facts = own::facts(interface)?;
        if json {
            entries.push(report(&facts));
            continue;
        }
        rows.push(vec![
            facts.registration.name.clone(),
            title(&facts.registration).unwrap_or_else(|| "(unnamed)".into()),
            commands(&facts.exposures),
            shown(&facts.registration),
            facts.registration.registered,
        ]);
    }
    let mut warnings = own::warnings(&listed);
    for unread in listed["unreadable"].as_array().into_iter().flatten() {
        let part = |member: &str| unread[member].as_str().unwrap_or_default();
        let skipped = format!(
            "skipped the registered interface {}: {}",
            part("name"),
            part("message")
        );
        warnings.push(Warning::new(skipped).hints(own::hints(unread)));
    }
    let answer = if json {
        Answer::report("interfaces", Json::Array(entries))
    } else {
        Answer::text(table(&rows, &[3, 3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}

/// One interface as it is saved, for a command that changes nothing.
fn saved(name: &str) -> Result<(Facts, Vec<u8>)> {
    let store = Store::read()?.ok_or_else(|| absent(&argument(name)))?;
    if !names::shaped(name) {
        return Err(absent(&argument(name)));
    }
    (store.document(name)).map_err(|unread| unreadable(&store, name, unread))
}

/// Prints the OBI of an interface's commands, for callers that have no more
/// than this.
pub(in crate::install) fn describe(args: &ArgMatches, warnings: &Warnings) -> Result<Answer> {
    let name = arg(args, "name")?;
    let (facts, bytes) = saved(name)?;
    let interface = argument(name);
    if facts.exposures.is_empty() {
        return Err(
            uncoded(format!("{interface} has no command to describe")).hint(format!(
                "ob runtime expose {name} --at {name} gives it one for each operation"
            )),
        );
    }
    let (document, left_out) = run::described(&facts.registration, &facts.exposures, &bytes)
        .map_err(|why| {
            let why = text::visible(&why);
            trouble(format!(
                "cannot describe the commands of {interface}: {why}"
            ))
        })?;
    let left_out = left_out.iter().map(|what| {
        let what = text::visible(what);
        Warning::new(format!("left out {what}"))
    });
    if document.operations().is_empty() {
        left_out.for_each(|warning| warnings.warn(warning));
        let message = format!("{interface} has no command that can be described");
        return Err(trouble(message).hint(format!("ob runtime show {name} lists its commands")));
    }
    let text = crate::json::member_text(&Json::Laid(document.value().to_owned()), 0);
    Ok(Answer::text(text + "\n").warnings(left_out.collect()))
}

pub(in crate::install) fn show(args: &ArgMatches, json: bool) -> Called {
    let name = arg(args, "name")?;
    let input = Json::Object(vec![("name", Json::string(name))]);
    let found = own::call("getInterface", Some(input))?;
    if found.is_null() {
        return Err(absent(&argument(name)).into());
    }
    let facts = own::facts(&found["interface"])?;
    if json {
        return Ok(Answer::report("interface", report(&facts)));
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
    if let Some(updated) = &registration.updated {
        rows.insert(rows.len() - 1, ("updated", updated.clone()));
    }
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

pub(in crate::install) fn remove(args: &ArgMatches) -> Called {
    let name = arg(args, "name")?;
    let input = Json::Object(vec![("name", Json::string(name))]);
    let removed = own::call("removeInterface", Some(input))?;
    if let Some(problem) = own::refusal(&removed) {
        return Err(problem.into());
    }
    let too = removed["contextRemoved"] == true;
    let mut summary = if removed["outcome"] == "absent" {
        format!("already absent: interface {}", text::visible(name))
    } else {
        format!("removed interface {name}")
    };
    summary.push_str(match (too, removed["outcome"] == "absent") {
        (false, _) => "",
        (true, false) => " and the context stored for it",
        (true, true) => ". The context that a stopped removal had left is removed",
    });
    Ok(Answer::text(String::new())
        .summary(summary)
        .warnings(own::warnings(&removed)))
}
/// Finishes what is left where there is no such interface: whether context
/// went, and what stays. An earlier removal can have been stopped, or its file
/// deleted by hand, so this finishes the one, and names what is left of the
/// other: nothing says any more which name it had.
pub(super) fn finished() -> (bool, Option<Warning>) {
    let (finished, left) = crate::service::store::finish_removals(super::gone);
    let removes = |key: crate::service::store::Key| {
        let (document, source) = (text::shell(&key.document), text::shell(&key.source));
        format!("ob context remove {document} {source} removes it")
    };
    let hints: Vec<_> = left.into_iter().flatten().map(removes).collect();
    let said = "context is stored for a registration that is gone. No call uses it";
    let warning = (!hints.is_empty()).then(|| Warning::new(said.to_owned()).hints(hints));
    (finished, warning)
}
/// Removes an interface and what is stored for it: how many entries that
/// were, and what a person should know. None where there is no interface.
pub(super) fn removed(name: &str) -> Change<Option<(usize, Vec<Warning>)>> {
    if !names::shaped(name) || Store::read()?.is_none() {
        return Ok(None);
    }
    let store = Store::write()?;
    let id = match store.id(name) {
        Ok(id) => id,
        Err(Unreadable::Missing) => return Ok(None),
        // The file may be whole. Once it can be opened, ob can tell what is
        // stored for the interface.
        Err(unread @ (Unreadable::Exposed(_) | Unreadable::Io(_))) => {
            return Err(Stopped::unusable(&store, name, unread));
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
    let (sources, facts, document) = match store.document(name) {
        Ok((facts, document)) => (source_keys(&document), Some(facts), document),
        Err(unread @ Unreadable::Io(_)) => return Err(Stopped::unusable(&store, name, unread)),
        Err(_) => (vec![], store.facts(name).ok(), vec![]),
    };
    let unnoted = facts.and_then(|facts| give_up(&store, &facts, &facts.exposures, &document));
    // The registration goes before what is stored for it, without which a call
    // could go where nobody chose. From then on nothing uses or stores any.
    let remove = || store.remove(name).map(drop);
    let (forgotten, left) = match &key {
        Some(key) => crate::service::forget(key, sources, remove)?,
        None => remove().map(|()| (0, None))?,
    };
    let mut warnings = Vec::from_iter(unnoted);
    warnings.extend(left.map(|problem| {
        Warning::new(format!(
            "context stored for {name} was not removed: {}",
            problem.message
        ))
        .hints(vec!["ob context list shows what is stored".into()])
    }));
    if key.is_none() {
        let why = match twin {
            Some(twin) => format!("the registered interface {twin} has the same ID"),
            None => format!("ob could not read the registration of {name}"),
        };
        warnings.push(
            Warning::new(format!("{why}, so any context stored for it stays"))
                .hints(vec!["ob context list shows what is stored".into()]),
        );
    }
    Ok(Some((forgotten, warnings)))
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
        Some(version) => {
            let version = crate::json::quoted(version);
            format!("{} {}", text::visible(&name), text::visible(&version))
        }
        None => text::visible(&name).into_owned(),
    })
}
/// Where an interface came from, for its help and for whoever is asked to
/// trust it with something. It names no secret, since none is kept.
pub(super) fn registered(registration: &Registration) -> String {
    let interface = argument(&registration.name);
    format!("{interface} was registered from {}", shown(registration))
}
pub(super) fn shown(registration: &Registration) -> String {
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
        Origin::Supplied => "a call to interface:runtime".into(),
    }
}
pub(super) fn report(facts: &Facts) -> Json {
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
        Origin::Supplied => vec![("type", Json::string("supplied"))],
    };
    let mut members = vec![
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
    ];
    let updated = registration.updated.as_ref();
    members.extend(updated.map(|updated| ("updated", Json::string(updated))));
    Json::Object(members)
}

fn random_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| trouble(format!("cannot make an ID for the interface: {e}")))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
/// A time as RFC 3339 writes it in UTC, to the second.
pub(super) fn utc(time: SystemTime) -> String {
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
