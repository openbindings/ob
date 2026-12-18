//! Named schemas: `ob bundle`, and the view `ob show <obi> schemas/<key>`
//! prints. Resolution belongs to the SDK; the CLI owns acquisition,
//! presentation, and the transaction that publishes an edited snapshot.
mod bundle;
mod display;
mod edit;
mod embedding;
pub(crate) use embedding::inspect_embedding;
mod guard;
mod inventory;
pub(crate) mod resource;
pub(crate) use inventory::reached;

use crate::{exit::Status, findings, json::quoted, network, obi, output::Warnings, text};
use clap::ArgMatches;
use obi::Loaded;
use openbindings::{Document, Evidence, JsonMember, Reference, ReferenceReport};
use std::io::{self, IsTerminal};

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
    /// Detail lines (STYLE S2), indented under the error's line and any
    /// details it has, before its hints.
    fn details(mut self, details: impl IntoIterator<Item = String>) -> Self {
        let at = self
            .lines
            .iter()
            .position(|line| line.starts_with("hint: "))
            .unwrap_or(self.lines.len());
        self.lines.splice(
            at..at,
            details.into_iter().map(|detail| format!("  {detail}")),
        );
        self
    }
    /// The error's line, then its detail and hint lines.
    fn text(&self) -> String {
        let mut text = self.message.clone();
        for line in &self.lines {
            text.push('\n');
            text.push_str(line);
        }
        text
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
            crate::error::Error::Problem(problem) => problem.into(),
            crate::error::Error::Output(e) => e.into(),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// What ran out when the document's schemas reach one of ob's limits, the
/// resource as the SDK names it, in plain words with the bound: ob prepares
/// and inspects schemas under its document preparation limits. These
/// and ob's document admission limits are fixed. `None` for a resource the
/// SDK leaves to the evaluator to name.
pub(crate) fn limit_reached(resource: &str) -> Option<String> {
    let preparation = crate::document_limits::preparation();
    let mib = |bytes: usize| bytes >> 20;
    Some(match resource {
        "schema-nodes" => format!(
            "the document holds more than {} schemas and subschemas, ob's fixed limit",
            findings::grouped(preparation.max_schema_nodes)
        ),
        "schema-identity-bytes" => format!(
            "the document's schema identifiers, resolved to full URIs, take more than {} MiB in all, ob's fixed limit",
            mib(preparation.max_identity_bytes)
        ),
        "preparation-sdk-reservation-bytes" => format!(
            "preparing the schema needs more than {} MiB of memory, ob's fixed limit",
            mib(preparation.max_sdk_reservation_bytes)
        ),
        "preparation-sdk-work-units" => {
            "preparing the schema takes more work than ob's fixed limit allows".to_owned()
        }
        "reference-report-bytes" => format!(
            "the document's schema references take more than {} MiB of text to report, ob's fixed limit",
            mib(crate::document_limits::references().max_report_bytes)
        ),
        _ => return None,
    })
}

/// What a limit leaves the user: the document is not wrong for reaching it,
/// and its conformance, which reaching it does not affect, is still checked.
pub(crate) const LIMIT_NOT_AT_FAULT: &str =
    "the document is not at fault, and ob validate still checks its conformance";

/// The refusal of an incomplete reference report that reached a limit, in
/// ob's words (the SDK's text says the limit is configured, and a CLI user
/// configured nothing; e2e5-ci F1), its detail code where a rule ID goes
/// (STYLE S4), then what the limit stops, `consequence`. `None` for a
/// refusal that is not a limit.
pub(crate) fn reference_limit(
    limitation: &openbindings::ReferenceRefusal,
    consequence: &str,
) -> Option<String> {
    let openbindings::ResolutionFailureKind::LimitExceeded { resource } = &limitation.reason else {
        return None;
    };
    let reached = limit_reached(resource).unwrap_or_else(|| {
        "inspecting the document's schema references reached one of ob's fixed limits".to_owned()
    });
    Some(format!(
        "{reached} ({}), so {consequence}; {LIMIT_NOT_AT_FAULT}",
        limitation.code
    ))
}

fn incomplete_reference(code: &str, message: &str) -> (String, Option<String>) {
    (
        format!("cannot inspect every schema reference: {message} ({code})"),
        Some("correct the reference or provide the missing resource".into()),
    )
}

/// What an incomplete reference report stops, for a command that reads
/// every reference of the document.
fn references_unread(limitation: &openbindings::ReferenceRefusal) -> (String, Option<String>) {
    reference_limit(limitation, "ob cannot inspect every schema reference")
        .map(|message| (message, None))
        .unwrap_or_else(|| incomplete_reference(&limitation.code, &limitation.message))
}

/// The references of the document that are known, for a view that shows
/// them, and the warning it gives where they are not all of them: a view
/// shows what it can of a document it can read (R3), and says what stops
/// the rest in the words of a command that needs them all (STYLE S4).
pub(crate) fn known_references(doc: &Document) -> (Vec<Reference>, Option<crate::output::Warning>) {
    match doc.references_with_limits(crate::document_limits::references()) {
        ReferenceReport::Complete { references } => (references, None),
        ReferenceReport::Incomplete {
            retained,
            limitation,
        } => {
            let (message, hint) = references_unread(&limitation);
            let warning = crate::output::Warning::new(message).hints(hint.into_iter().collect());
            (retained, Some(warning))
        }
    }
}

/// `ob bundle` (choice 64).
pub(crate) fn bundle(args: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    match embed(args, warnings) {
        Ok(()) => Ok(0),
        Err(error) => {
            if !error.message.is_empty() {
                let mut err = crate::output::stderr();
                crate::output::diagnostic(&mut err, "error", error.text())?;
            }
            Ok(error.status.code())
        }
    }
}

/// The view of the named schema `key` that `ob show <obi> schemas/<key>`
/// prints, or with `json` the schema as stored.
pub(crate) fn show(
    loaded: &Loaded,
    key: &str,
    json: bool,
    warnings: &Warnings,
) -> crate::error::Result<()> {
    let doc = loaded
        .validation
        .document()
        .expect("ob show reads only a readable document");
    display::show(loaded, doc, key, json, crate::output::stdout(), warnings).or_else(|error| {
        if error.message.is_empty() {
            // A closed standard output stops the view and is no error.
            return Ok(());
        }
        Err(crate::error::Error::Command(error.status, error.text()))
    })
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Self::new(Status::Done, "");
        }
        Self::trouble(obi::reason(&error))
    }
}

fn embed(args: &ArgMatches, warnings: &Warnings) -> Result<()> {
    let arg = |name| {
        args.try_get_one::<String>(name)
            .ok()
            .flatten()
            .map(String::as_str)
            .unwrap_or("")
    };
    let path = arg("obi");
    if obi::is_url(path) {
        return Err(Error::trouble("the document to change must be a path or -")
            .hint("ob bundle --help shows the syntax"));
    }
    let loaded = obi::local(path)?.loaded(path)?;
    // Bundling into the consumer cannot repair the independent schema
    // environment of an adopted operation. Refuse before doing any I/O.
    if let Some(doc) = loaded.validation.document()
        && doc
            .value()
            .get("operations")
            .and_then(|m| m.members())
            .is_some_and(|mut ops| ops.any(|op| op.value.get("$ref").is_some()))
    {
        return Err(Error::refused(
            "cannot bundle schemas across native operation references, nothing written",
        )
        .hint("bundle the operation schemas at their original owner"));
    }
    let doc = readable(&loaded, path)?;
    crate::documents::require_version(&loaded, path, "nothing was written")?;
    let uris = args
        .get_many::<String>("uri")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let mut network = network::Session::default();
    let progress = io::stderr().is_terminal();
    let change = bundle::plan(doc, path, &uris, |uri| {
        if progress {
            crate::output::summary(
                &mut crate::output::stderr(),
                format_args!("fetching {}", text::public_url(uri)),
            )?;
        }
        network
            .get(uri, network::Purpose::Schema)
            .map_err(|f| crate::error::Error::from(f).into())
    })?;
    edit::finish(
        &loaded,
        change,
        path,
        args.get_one::<bool>("dry-run") == Some(&true),
        arg("format") == "json",
        (crate::output::stdout(), crate::output::stderr()),
        warnings,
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
    Err(findings::unreadable(loaded, &text::hint_document(path)).into())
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
        ))
        .hint("make /schemas an object keyed by schema name"));
    }
    if let Some(member) = map
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .find(|m| m.name.as_str().as_deref() == Some(key))
    {
        return Ok(member);
    }
    let keys: Vec<_> = map
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str().map(crate::names::member_name))
        .collect();
    let argument = if loaded.name == "<stdin>" {
        "-"
    } else {
        &loaded.name
    };
    let there = crate::names::There {
        holder: "it",
        noun: ("schema", "schemas"),
        names: &keys,
        list: Some(format!("ob show {}", text::hint_document(argument))),
    };
    let message = format!(
        "no schema named {} in {}",
        quoted(key),
        text::visible(&loaded.name)
    );
    // The did-you-mean in the form ob show takes a schema in.
    if let Some(close) = crate::names::closest(key, keys.iter().copied()) {
        return Err(
            Error::trouble(message).hint(format!("did you mean schemas/{}?", text::visible(close)))
        );
    }
    Err(Error::trouble(crate::names::unknown(
        &message,
        key,
        [],
        &there,
    )))
}

fn schema_path(key: &str) -> String {
    format!("/schemas/{}", key.replace('~', "~0").replace('/', "~1"))
}

#[cfg(test)]
#[test]
fn incomplete_reference_inventory_names_the_unavailable_resource() {
    let (message, hint) =
        incomplete_reference("missing-resource", "urn:inventory:item is unavailable");
    assert!(message.contains("urn:inventory:item is unavailable (missing-resource)"));
    assert_eq!(
        hint.as_deref(),
        Some("correct the reference or provide the missing resource")
    );
}
