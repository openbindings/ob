//! Reading a document argument (spine, R1 and R2): a path, `-` for standard
//! input, or a URL, judged by the SDK's document validation. URLs go through
//! the SDK's HTTP discovery, on a runtime made for the first one.
use crate::{exit::Status, text};
use openbindings::{DocumentValidation, JsonLimits, VersionRefusal, validate_document};
use openbindings_http_discovery::{ClientOptions, DiscoveryOutcome, native::Client};
use std::{
    io::{self, Read},
    sync::Arc,
};

/// A document read and judged.
pub(crate) struct Loaded {
    /// The argument as given, or `<stdin>`.
    pub(crate) name: String,
    /// The bytes judged, for character columns.
    pub(crate) text: Arc<[u8]>,
    pub(crate) validation: DocumentValidation,
}

/// Why a document was not judged, or a check of it was not made.
pub(crate) struct Problem {
    pub(crate) status: Status,
    /// ob's code for the class: shown in text for a refusal or no verdict
    /// (spine, R7), and always in JSON.
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) hints: Vec<String>,
}

impl Problem {
    pub(crate) fn new(status: Status, code: &'static str, message: String) -> Self {
        Self {
            status,
            code,
            message,
            hints: Vec::new(),
        }
    }

    pub(crate) fn hint(mut self, hint: String) -> Self {
        self.hints.push(hint);
        self
    }

    /// The `error:` line's text.
    pub(crate) fn text(&self) -> String {
        match self.status {
            Status::Refused | Status::NoVerdict => format!("{} ({})", self.message, self.code),
            _ => self.message.clone(),
        }
    }
}

/// The name findings and reports use for an argument (spine, R7).
pub(crate) fn name(argument: &str) -> &str {
    if argument == "-" { "<stdin>" } else { argument }
}

#[derive(Default)]
pub(crate) struct Reader {
    discovery: Option<(tokio::runtime::Runtime, Client)>,
}

impl Reader {
    /// A reader configured with R1's document-size allowance for origin discovery.
    pub(crate) fn for_document_limit() -> Result<Self, Problem> {
        let options = ClientOptions {
            allow_http: true,
            max_document_bytes: JsonLimits::default().max_bytes,
            ..ClientOptions::default()
        };
        let discovery = start(options)
            .map_err(|message| Problem::new(Status::Trouble, "ERR_DOCUMENT_UNREADABLE", message))?;
        Ok(Self {
            discovery: Some(discovery),
        })
    }

    pub(crate) fn read(&mut self, argument: &str) -> Result<Loaded, Problem> {
        if is_url(argument) {
            return self.fetch(argument);
        }
        let text = if argument == "-" {
            admitted(io::stdin().lock())
        } else {
            std::fs::File::open(argument).and_then(admitted)
        }
        .map_err(|error| unreadable(argument, &error))?;
        let validation = validate_document(&text);
        judge(argument, text.into(), validation)
    }

    fn fetch(&mut self, url: &str) -> Result<Loaded, Problem> {
        let options = ClientOptions {
            allow_http: true,
            ..ClientOptions::default()
        };
        if options.endpoint(url).is_err() {
            return Err(Problem::new(
                Status::Trouble,
                "ERR_DOCUMENT_UNREADABLE",
                format!(
                    "{url} is not an origin; this build of ob reads a URL only as an origin, looked up at /.well-known/openbindings"
                ),
            )
            .hint(format!(
                "fetch it with another tool and give ob the file, or the document on standard input:\n    curl -sfL {} > <file>",
                text::shell(url)
            )));
        }
        if self.discovery.is_none() {
            self.discovery = Some(start(options).map_err(|message| {
                Problem::new(Status::Trouble, "ERR_DOCUMENT_UNREADABLE", message)
            })?);
        }
        let (runtime, client) = self.discovery.as_ref().expect("discovery started");
        let result = runtime.block_on(client.discover(url)).map_err(|error| {
            Problem::new(
                Status::Trouble,
                "ERR_DOCUMENT_UNREADABLE",
                format!("cannot read {url}: {error}"),
            )
        })?;
        let requested = result
            .metadata
            .as_ref()
            .map_or(url, |metadata| metadata.requested_url.as_str());
        let failed = |message: String| {
            Err(Problem::new(
                Status::Trouble,
                "ERR_DOCUMENT_UNREADABLE",
                message,
            ))
        };
        let validation = match result.outcome {
            DiscoveryOutcome::Found { document } => document.document().validate(),
            DiscoveryOutcome::NonConformant { validation }
            | DiscoveryOutcome::Undetermined { validation } => Ok(validation),
            DiscoveryOutcome::VersionRefused { refusal } => Err(refusal),
            DiscoveryOutcome::Absent => {
                return Err(Problem::new(
                    Status::No,
                    "ERR_NO_OBI_PUBLISHED",
                    format!("no OBI is published at {url}"),
                ));
            }
            DiscoveryOutcome::Gated => {
                let status = result.metadata.as_ref().map_or(401, |m| m.status);
                return Err(Problem::new(
                    Status::Trouble,
                    "ERR_DOCUMENT_UNREADABLE",
                    format!("{requested} asks for sign-in ({status}), which ob does not supply"),
                )
                .hint(format!(
                    "fetch it with a tool that can sign in and keep the result, then give ob the file:\n    curl -sf -H \"Authorization: Bearer $TOKEN\" {} > <file>",
                    text::shell(requested)
                )));
            }
            DiscoveryOutcome::HttpStatus => {
                let status = result.metadata.as_ref().map_or(0, |m| m.status);
                return failed(format!("{requested} answered HTTP {status}"));
            }
            DiscoveryOutcome::BodyLimit { limit } => {
                return failed(format!(
                    "{requested} served more than {limit} bytes, the most ob reads from a URL"
                ));
            }
            DiscoveryOutcome::TransportError { error } | DiscoveryOutcome::BodyError { error } => {
                return failed(format!("cannot read {requested}: {}", error.message));
            }
            DiscoveryOutcome::Timeout => return failed(format!("{requested} timed out")),
            _ => return failed(format!("cannot read {requested}")),
        };
        let text = result.body.expect("a judged response keeps its body");
        judge(url, text, validation)
    }
}

/// A judged document, or the refusal of one from another line, which is
/// never judged by 0.2's rules (spine, R2).
fn judge(
    argument: &str,
    text: Arc<[u8]>,
    validation: Result<DocumentValidation, VersionRefusal>,
) -> Result<Loaded, Problem> {
    let name = name(argument);
    match validation {
        Ok(validation) => Ok(Loaded {
            name: name.to_owned(),
            text,
            validation,
        }),
        Err(refusal) => Err(Problem::new(
            Status::Refused,
            "ERR_UNSUPPORTED_VERSION",
            format!(
                "{name} declares OpenBindings {}, outside the 0.2 line this ob reads, so it is not checked",
                text::visible(refusal.declared())
            ),
        )
        .hint("ob help documents says which versions this ob reads".to_owned())),
    }
}

/// Judge bytes acquired from an explicit document URL using the same version policy as a file.
pub(crate) fn from_bytes(argument: &str, bytes: Vec<u8>) -> Result<Loaded, Problem> {
    let validation = validate_document(&bytes);
    judge(argument, bytes.into(), validation)
}

fn is_url(argument: &str) -> bool {
    let lower = argument.get(..8).unwrap_or(argument).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Read at most one byte past the SDK's default admission limit: the SDK
/// judges a longer text by that byte (byte-limit) without the rest.
fn admitted(reader: impl Read) -> io::Result<Vec<u8>> {
    let limit = JsonLimits::default().max_bytes as u64;
    let mut text = Vec::new();
    reader.take(limit + 1).read_to_end(&mut text)?;
    Ok(text)
}

fn unreadable(argument: &str, error: &io::Error) -> Problem {
    let source = if argument == "-" {
        "standard input"
    } else {
        argument
    };
    Problem::new(
        Status::Trouble,
        "ERR_DOCUMENT_UNREADABLE",
        format!("cannot read {source}: {}", reason(error)),
    )
}

/// Why a file could not be read, in a few words.
pub(crate) fn reason(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "no such file".to_owned(),
        io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        io::ErrorKind::IsADirectory => "it is a directory".to_owned(),
        _ => error.to_string(),
    }
}

fn start(options: ClientOptions) -> Result<(tokio::runtime::Runtime, Client), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start HTTP discovery: {error}"))?;
    let client = Client::new(reqwest::Client::builder(), options)
        .map_err(|error| format!("cannot start HTTP discovery: {error}"))?;
    Ok((runtime, client))
}
