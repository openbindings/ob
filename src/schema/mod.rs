//! Named schema commands. Resolution belongs to the SDK; the CLI owns acquisition,
//! presentation, and the transaction that publishes an edited snapshot.
mod bundle;
mod display;
mod edit;
mod guard;
mod inventory;
mod rename;
pub(crate) mod resource;

use crate::{command_id::CommandId, exit::Status, findings, json::quoted, network, obi, text};
use clap::ArgMatches;
use obi::Loaded;
use openbindings::{Conformance, Document, Evidence, JsonMember};
use std::io::{self, IsTerminal, Write};

pub(crate) enum Command {
    List,
    Show,
    Rename,
    Remove,
    Bundle,
}

impl Command {
    pub(crate) fn from_id(id: CommandId) -> Option<Self> {
        Some(match id {
            CommandId::SchemaList => Self::List,
            CommandId::SchemaShow => Self::Show,
            CommandId::SchemaRename => Self::Rename,
            CommandId::SchemaRemove => Self::Remove,
            CommandId::SchemaBundle => Self::Bundle,
            _ => return None,
        })
    }
}

#[derive(Debug)]
struct Error {
    status: Status,
    message: String,
    lines: Vec<String>,
}

impl Error {
    fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            lines: Vec::new(),
        }
    }
    fn trouble(message: impl Into<String>) -> Self {
        Self::new(Status::Trouble, message)
    }
    fn refused(message: impl Into<String>) -> Self {
        Self::new(Status::Refused, message)
    }
    fn hint(mut self, message: impl AsRef<str>) -> Self {
        self.lines.push(format!("hint: {}", message.as_ref()));
        self
    }
}

impl From<obi::Problem> for Error {
    fn from(problem: obi::Problem) -> Self {
        Self {
            status: problem.status,
            message: problem.text(),
            lines: problem
                .hints
                .into_iter()
                .map(|hint| format!("hint: {hint}"))
                .collect(),
        }
    }
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::new(status, message),
            crate::error::Error::Output(e) => e.into(),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

pub(crate) fn run(command: Command, args: &ArgMatches) -> io::Result<u8> {
    match execute(command, args) {
        Ok(()) => Ok(0),
        Err(error) => {
            let mut stderr = io::stderr().lock();
            if !error.message.is_empty() {
                crate::output::diagnostic(&mut stderr, "error", error.message)?;
            }
            for line in error.lines {
                writeln!(stderr, "{line}")?;
            }
            Ok(error.status.code())
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Self::new(Status::Done, "");
        }
        Self::trouble(obi::reason(&error))
    }
}

fn execute(command: Command, args: &ArgMatches) -> Result<()> {
    let arg = |name| {
        args.try_get_one::<String>(name)
            .ok()
            .flatten()
            .map(String::as_str)
            .unwrap_or("")
    };
    let path = arg("obi");
    let json = arg("format") == "json";
    let display = matches!(command, Command::Show | Command::List);
    if obi::is_url(path) && !display {
        let verb = match command {
            Command::Rename => "rename",
            Command::Remove => "remove",
            _ => "bundle",
        };
        return Err(Error::trouble("the document to change must be a path or -")
            .hint(format!("ob schema {verb} --help shows the syntax")));
    }
    let loaded = obi::Reader::default().read(path)?;
    let doc = readable(&loaded, path)?;
    if !display {
        crate::documents::require_version(&loaded, path, "nothing was written")?;
    }
    if display {
        warn_draft(&loaded, path)?;
    }
    let key = &schema_key(arg("key"));
    let change = match command {
        Command::List => return display::list(&loaded, doc, json),
        Command::Show => return display::show(&loaded, doc, key, json, io::stdout().lock()),
        Command::Rename => rename::plan(&loaded, doc, key, arg("new-key"))?,
        Command::Remove => edit::remove(&loaded, doc, key)?,
        Command::Bundle => {
            let uris = args
                .get_many::<String>("uri")
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>();
            let mut network = network::Session::default();
            let progress = io::stderr().is_terminal();
            bundle::plan(doc, path, &uris, |uri| {
                if progress {
                    writeln!(io::stderr(), "fetching {}", text::public_url(uri))?;
                }
                network
                    .get(uri, network::Purpose::Schema)
                    .map_err(|f| crate::error::Error::from(f).into())
            })?
        }
    };
    edit::finish(
        &loaded,
        change,
        path,
        args.get_one::<bool>("dry-run") == Some(&true),
        json,
        io::stdout().lock(),
        io::stderr().lock(),
    )
}

fn readable<'a>(loaded: &'a Loaded, path: &str) -> Result<&'a Document> {
    let v = &loaded.validation;
    if let Some(doc) = v.document()
        && v.report().evidence.get("OBI-01") == Some(&Evidence::Met)
        && doc.value().view().members().is_some()
    {
        return Ok(doc);
    }
    let mut error = Error::trouble(format!(
        "cannot read {} as an OpenBindings document",
        text::visible(&loaded.name)
    ));
    error.lines.extend(
        findings::shown(loaded)
            .iter()
            .take(3)
            .map(|s| format!("  {}", s.line(&loaded.name))),
    );
    Err(error.hint(validate_hint(path)))
}

fn validate_hint(path: &str) -> String {
    format!(
        "ob validate {} lists the findings",
        text::hint_document(path)
    )
}

fn warn_draft(loaded: &Loaded, path: &str) -> Result<()> {
    let report = loaded.validation.report();
    let (word, status) = match report.conclusion {
        Conformance::Conformant => return Ok(()),
        Conformance::NonConformant => ("non-conformant", Evidence::Violated),
        Conformance::Undetermined => ("undetermined", Evidence::Inconclusive),
    };
    let rules = report
        .evidence
        .iter()
        .filter_map(|(r, e)| (*e == status).then_some(*r))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(
        io::stderr().lock(),
        "warning: {} is {word} ({rules}); {}",
        text::visible(&loaded.name),
        validate_hint(path)
    )?;
    Ok(())
}

fn schema_member<'a>(loaded: &Loaded, doc: &'a Document, key: &str) -> Result<JsonMember<'a>> {
    let map = doc.value().get("schemas");
    if let Some(map) = map
        && map.members().is_none()
    {
        let at = map.location();
        return Err(Error::trouble(format!(
            "cannot look up schema {}: unreadable schemas at {}:{}:{} (at /schemas)",
            quoted(key),
            text::visible(&loaded.name),
            at.line,
            text::column(&loaded.text, &at)
        )));
    }
    if let Some(member) = map
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .find(|m| m.name.as_str() == Some(key))
    {
        return Ok(member);
    }
    let mut err = Error::trouble(format!(
        "no schema named {} in {}",
        quoted(key),
        text::visible(&loaded.name)
    ));
    let keys: Vec<_> = map
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .collect();
    if let Some(suggestion) = crate::validate::suggest_key(key, keys.iter().copied()) {
        err = err.hint(format!("did you mean {}?", text::visible(suggestion)));
    } else if keys.len() <= LISTED {
        // What there is, as every unknown name says when none is close.
        for key in keys {
            err.message.push_str("\n  ");
            err.message.push_str(&text::visible(key));
        }
    } else {
        let argument = if loaded.name == "<stdin>" {
            "-"
        } else {
            &loaded.name
        };
        err = err.hint(format!(
            "ob schema list {} lists them",
            text::hint_document(argument)
        ));
    }
    Err(err)
}

/// The key a schema argument names: a key as given, or the key that a
/// same-document reference to the schema names, as ob prints references,
/// such as #/schemas/TokenInfo (§7.3, e2e3-dogfood F7). A key never starts
/// with #, so the two spellings never collide (OBI-04).
fn schema_key(argument: &str) -> std::borrow::Cow<'_, str> {
    let token = argument
        .strip_prefix("#/schemas/")
        .and_then(|encoded| {
            percent_encoding::percent_decode_str(encoded)
                .decode_utf8()
                .ok()
        })
        .filter(|token| !token.is_empty() && !token.contains('/'));
    match token {
        Some(token) => token.replace("~1", "/").replace("~0", "~").into(),
        None => argument.into(),
    }
}

/// Up to this many keys are listed when a name is close to none of them.
const LISTED: usize = 20;

fn schema_path(key: &str) -> String {
    format!("/schemas/{}", key.replace('~', "~0").replace('/', "~1"))
}
