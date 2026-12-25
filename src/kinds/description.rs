//! Optional description ingestion supplied by built-in kinds.
use openbindings::{JsonRef, JsonValue};

/// The HTTP response and byte limit a kind accepts when reading a description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Retrieval {
    pub accept: Option<&'static str>,
    pub status: u16,
    pub status_hint: &'static str,
    pub sign_in: &'static str,
    pub limit: usize,
}
/// How the built-in readers get a description. It is one value, so that ob
/// reads a URL once and not for each of them.
pub static DESCRIPTION: Retrieval = Retrieval {
    limit: crate::document_limits::BYTES,
    accept: None,
    status: 200,
    status_hint: "; ob reads a description only from a complete 200 response",
    sign_in: "fetch the description with a tool that can sign in, and give it to --from - with its URL as --location",
};

pub trait DescriptionHints {
    fn piped(&self, location: &str) -> String;
    fn add(&self, options: &str) -> String;
    fn pull(&self, options: &str) -> String;
}

pub struct DescriptionInput<'a> {
    pub from: &'a str,
    pub resources: &'a [(&'a str, Vec<u8>)],
    pub shown: &'a str,
    pub bytes: &'a [u8],
    pub size: Option<u64>,
    pub location: Option<&'a str>,
    pub served: Option<&'a str>,
    pub moved: Option<&'a str>,
    pub redirected: Option<&'a str>,
    pub key: &'a str,
    pub named: Option<&'a str>,
    /// The kind of the stored source this input replaces, if any. When
    /// --kind names none, a reader can refuse to move the source from it.
    pub kept: Option<&'a str>,
    pub dry_run: bool,
    pub hints: &'a dyn DescriptionHints,
}

pub struct Recognised {
    pub kind: &'static str,
    /// The kind's introduction to the command that adds this document.
    pub message: &'static str,
}

#[derive(Clone, Copy)]
pub enum DescriptionText<'a> {
    Json(openbindings::JsonRef<'a>),
    Unparsed(&'a [u8]),
}
impl Recognised {
    pub fn hint(&self, command: &str) -> String {
        format!("{}:\n    {command}", self.message)
    }
}

pub struct Ingested {
    pub kind: &'static str,
    pub data: JsonValue,
    pub warnings: Vec<SourceNote>,
}

#[derive(Default, Debug)]
pub struct SourceNote {
    pub message: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
}

impl SourceNote {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
    pub fn hints(mut self, hints: Vec<String>) -> Self {
        self.hints = hints;
        self
    }
}

#[derive(Debug)]
pub struct DescriptionError {
    pub refused: bool,
    pub message: String,
    pub code: String,
    pub hints: Vec<String>,
}

impl DescriptionError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            refused: false,
            message: message.into(),
            code: String::new(),
            hints: Vec::new(),
        }
    }
    pub fn refuse(message: impl Into<String>) -> Self {
        Self {
            refused: true,
            ..Self::usage(message)
        }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }
    pub fn coded(mut self, code: String) -> Self {
        self.code = code;
        self
    }
}

/// Compare a stored context with the replacement.
pub type KeptContextCheck<'a> = Box<dyn Fn(KeptContext<'_>) -> Vec<NotOffered> + 'a>;
/// What to compare.
#[derive(Clone, Copy)]
pub struct KeptContext<'a> {
    /// What is stored for the version before, and what goes on of it.
    pub contexts: [JsonRef<'a>; 2],
    /// Absent for all that a source describes, and present for one operation:
    /// the data of its bindings before and now.
    pub targets: Option<[&'a [JsonRef<'a>]; 2]>,
    /// Whether the login was chosen for the operation alone. Then a call goes
    /// on with that one only.
    pub own: bool,
}

/// A stored choice that the replacement does not offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotOffered {
    /// In words, what was chosen and what is offered.
    pub said: String,
    /// Whether the calls did something else before, so that this is a change.
    pub before: bool,
    pub then: Then,
}
/// What a call does with a choice, stored for the source, that is not offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// It stops, and a person chooses again.
    Stops,
    /// It goes on without a login, while nothing is stored for another one that
    /// is offered.
    NoLogin,
    /// It goes where the person said, whatever the description offers.
    Stays,
}

/// A family can share one reader across its editions. The caller reads the
/// input once. The reader returns None for a document outside its family.
pub trait DescriptionReader {
    fn recognise(&self, text: DescriptionText<'_>) -> Option<Recognised>;
    fn ingest(&self, input: &DescriptionInput<'_>) -> Result<Option<Ingested>, DescriptionError>;
    fn retrieval(&self) -> &'static Retrieval;
    /// Asked before the text is known, so a reader whose source keeps no
    /// location refuses one in `ingest`.
    fn check_location(&self, location: &str) -> Result<(), String> {
        let absolute = fluent_uri::Uri::parse(location).is_ok_and(|uri| {
            uri.fragment().is_none() && uri.authority().is_none_or(|a| a.userinfo().is_none())
        });
        if absolute {
            Ok(())
        } else {
            Err("--location takes an absolute URI without a fragment or credentials, such as https://api.example.com/openapi.yaml".into())
        }
    }
    fn sign_in(&self, url: &str, hints: &dyn DescriptionHints) -> String;
    fn add_hint(&self, command: &str) -> String;
    /// Missing resources in replacement data supplied directly to the kind.
    fn missing_resources(
        &self,
        _data: JsonRef<'_>,
        _hints: &dyn super::SourceHints,
    ) -> Vec<SourceNote> {
        Vec::new()
    }
    /// Whether a call through this description could require context, including a choice.
    /// Return true when the reader cannot rule out a challenge.
    fn may_require_context(&self, _data: JsonRef<'_>) -> bool {
        true
    }
    /// A kept source context, or a choice for the operation whose bindings
    /// supply these targets, that the replacement description no longer offers.
    fn kept_context_check<'a>(
        &self,
        _old: JsonRef<'a>,
        _new: JsonRef<'a>,
    ) -> Option<KeptContextCheck<'a>> {
        None
    }
    /// Whether a replacement could require credentials when preflight cannot judge.
    fn may_require_credentials(&self, _data: JsonRef<'_>) -> bool {
        true
    }
    fn replacement_note(
        &self,
        _old: JsonRef<'_>,
        _new: JsonRef<'_>,
        _change_verb: &str,
    ) -> Option<String> {
        None
    }
}
