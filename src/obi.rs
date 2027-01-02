//! Reading a document argument (spine, R1 and R2): a path, `-` for standard
//! input, or a URL, judged by the SDK's document validation. A URL is read
//! by ob's one network policy (`network`): an origin at its well-known path,
//! any other URL as given.
use crate::{
    exit::Status,
    install::interfaces::{self, Origin},
    json::Json,
    network,
    output::Warnings,
    run::Run,
    service::document_key,
    text,
};
use openbindings::{DocumentValidation, VersionRefusal};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    sync::{Arc, Mutex, PoisonError},
};

/// A document read and judged.
pub(crate) struct Loaded {
    /// The argument as given, or `<stdin>`.
    pub(crate) name: String,
    /// The bytes judged, for character columns.
    pub(crate) text: Arc<[u8]>,
    pub(crate) validation: DocumentValidation,
    /// For a document selected inside the file it was read from (ob validate
    /// --at), where its text lies there: its places are the file's
    /// ([`Loaded::place`]).
    pub(crate) within: Option<crate::findings::Within>,
    /// Where the document came from, when read from an address.
    pub(crate) origin: Option<Origin>,
    /// What handed it out, where it was read from an address now.
    pub(crate) by: Option<crate::network::address::HandedOut>,
}

impl Loaded {
    pub(crate) fn limit_hint(&self) -> Option<String> {
        self.validation
            .report()
            .findings
            .iter()
            .find_map(|f| crate::findings::admission_limit(f.code))
            .map(|bound| {
                if self
                    .validation
                    .report()
                    .findings
                    .iter()
                    .any(|finding| finding.code == "depth-limit")
                {
                    format!(
                        "reduce the nesting to stay within {}. {}",
                        bound.limit,
                        openbindings_cli::text::DOCUMENT_LIMIT_HINT
                    )
                } else {
                    openbindings_cli::text::DOCUMENT_LIMIT_HINT.to_owned()
                }
            })
    }
}

/// Why ob could not read a document, as a JSON error's `reason` says it
/// (section 5, choice 77): told by what failed, never by its sentence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unread {
    /// Nothing is there: no such file, a URL that answered 404, or a pointer
    /// (ob validate --at) that reaches no value.
    NotFound,
    /// A server answered 401 or 403.
    SignIn,
    /// A server answered another status that gives no document.
    HttpStatus,
    /// A server redirected to a URL ob does not go to.
    Redirect,
    /// The connection could not be made, or broke off.
    Unreachable,
    /// No answer within ob's deadline.
    Deadline,
    /// Not a URL ob can fetch.
    NotAUrl,
    /// What is there cannot be read: a file ob may not open, a directory, or
    /// bytes that hold no document.
    NotReadable,
}
impl Unread {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not-found",
            Self::SignIn => "sign-in",
            Self::HttpStatus => "http-status",
            Self::Redirect => "redirect",
            Self::Unreachable => "unreachable",
            Self::Deadline => "deadline",
            Self::NotAUrl => "not-a-url",
            Self::NotReadable => "not-readable",
        }
    }
}

/// Why a document was not judged, or a check of it was not made.
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    pub(crate) status: Status,
    /// The failure's code, an interface's or ob's for the class (spine,
    /// R7), which its text ends with as its JSON carries it; empty for a
    /// failure no class covers.
    pub(crate) code: &'static str,
    /// The error's sentence, which is all a JSON report carries.
    pub(crate) message: String,
    /// Detail lines under the `error:` line (STYLE S2), bare and visible:
    /// text only.
    pub(crate) details: Vec<String>,
    pub(crate) hints: Vec<String>,
    pub(crate) suggestion: Option<Box<str>>,
    /// For a document ob could not read, why, and the HTTP status when a
    /// server answered: a JSON report's alone.
    pub(crate) unread: Option<Box<ReadFailure>>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReadFailure {
    #[serde(serialize_with = "serialize_unread")]
    pub(crate) reason: Unread,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retry_after: Option<Box<str>>,
}

fn serialize_unread<S: serde::Serializer>(why: &Unread, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(why.as_str())
}

impl ReadFailure {
    pub(crate) fn fields(&self) -> impl Iterator<Item = (&'static str, Json)> {
        std::iter::once(("reason", Json::string(self.reason.as_str())))
            .chain(
                self.status
                    .map(|status| ("status", Json::Number(status.into()))),
            )
            .chain(
                self.retry_after
                    .as_ref()
                    .map(|value| ("retryAfter", Json::string(value.as_ref()))),
            )
    }
}

/// A document ob could not read (STYLE S4): `message` as the text says it,
/// and why, with the HTTP status when a server answered, as its JSON does.
pub(crate) fn unread(why: Unread, status: Option<u16>, message: String) -> Problem {
    Problem {
        unread: Some(Box::new(ReadFailure {
            reason: why,
            status,
            retry_after: None,
        })),
        ..Problem::new(Status::Trouble, "ERR_DOCUMENT_UNREADABLE", message)
    }
}

impl Problem {
    pub(crate) fn new(status: Status, code: &'static str, message: String) -> Self {
        Self {
            status,
            code,
            message,
            details: Vec::new(),
            hints: Vec::new(),
            suggestion: None,
            unread: None,
        }
    }

    /// The `error` of a report's entry: its code, where it has one, its
    /// sentence, its detail lines, and for a document ob could not read, why
    /// (section 5; choice 79).
    pub(crate) fn json(&self) -> Json {
        let mut members = Vec::new();
        if !self.code.is_empty() {
            members.push(("code", Json::string(self.code)));
        }
        members.push(("message", Json::string(&self.message)));
        let details = self.details.iter().map(Json::string).collect();
        members.push(("details", Json::Array(details)));
        if let Some(unread) = &self.unread {
            members.extend(unread.fields());
        }
        Json::Line(members)
    }

    pub(crate) fn hint(mut self, hint: String) -> Self {
        self.hints.push(hint);
        self
    }

    /// The `error:` line's own text, ending with the code (R7).
    pub(crate) fn line(&self) -> String {
        crate::output::error_line(&self.message, self.code)
    }

    /// The `error:` line's text, then its detail lines, each indented two
    /// spaces.
    pub(crate) fn text(&self) -> String {
        let mut text = self.line();
        for detail in &self.details {
            text.push_str("\n  ");
            text.push_str(detail);
        }
        text
    }

    /// [Problem::text], then a `hint:` line for each hint: everything a
    /// command prints after `error: `.
    pub(crate) fn printed(&self) -> String {
        let mut text = self.text();
        for hint in &self.hints {
            text.push_str("\nhint: ");
            text.push_str(hint);
        }
        text
    }
}

/// The name findings and reports use for an argument (spine, R7).
pub(crate) fn name(argument: &str) -> &str {
    if argument == "-" { "<stdin>" } else { argument }
}

/// Admitted source bytes are retained even when the declared version is refused.
pub(crate) struct Versioned {
    pub(crate) text: Arc<[u8]>,
    pub(crate) validation: Result<DocumentValidation, VersionRefusal>,
    /// As in [Loaded].
    pub(crate) origin: Option<Origin>,
    pub(crate) by: Option<crate::network::address::HandedOut>,
}

impl Versioned {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Self {
        let validation = crate::document_limits::validate(&bytes);
        Self {
            text: bytes.into(),
            validation,
            origin: None,
            by: None,
        }
    }

    pub(crate) fn loaded(self, argument: &str) -> Result<Loaded, Problem> {
        judge(argument, self)
    }
}

/// A document argument that is no URL, read without fetching, for the run of
/// this thread: a path or `-`.
pub(crate) fn local(argument: &str) -> Result<Versioned, Problem> {
    local_for(argument, &Run::here())
}

/// [`local`] for a command that takes its streams and folder from `run`.
fn local_for(argument: &str, run: &Run) -> Result<Versioned, Problem> {
    Ok(versioned(argument, local_bytes(argument, run)?))
}

/// Read just the selected document. Never repeat a read, including a failed one.
pub(crate) fn invocation_document(argument: &str) -> Result<Versioned, Problem> {
    let run = Run::here();
    let read = local_bytes_with(argument, &run, |path| {
        #[cfg(not(windows))]
        {
            open(path)
        }
        #[cfg(windows)]
        after_replacement(
            open(path),
            || run.is_process() && regular_file_here(path),
            || std::fs::File::open(path),
        )
    })?;
    Ok(versioned(argument, read))
}

fn versioned(argument: &str, (bytes, origin): (Vec<u8>, Option<Origin>)) -> Versioned {
    match interfaces::validated(argument) {
        Some(validation) => Versioned {
            text: bytes.into(),
            validation,
            origin,
            by: None,
        },
        None => Versioned {
            origin,
            ..Versioned::from_bytes(bytes)
        },
    }
}

/// Whether an argument names a document that ob reads from an address.
pub(crate) fn read_only(argument: &str) -> bool {
    is_url(argument)
}

/// Read local bytes once. A file can change between reads.
pub(crate) fn local_bytes(argument: &str, run: &Run) -> Result<(Vec<u8>, Option<Origin>), Problem> {
    local_bytes_with(argument, run, |path| open(path))
}

fn local_bytes_with(
    argument: &str,
    run: &Run,
    open_file: impl FnOnce(&std::path::Path) -> io::Result<std::fs::File>,
) -> Result<(Vec<u8>, Option<Origin>), Problem> {
    if let Some(read) = interfaces::of_a_file(argument) {
        return Ok((read?, None));
    }
    let read = if argument == "-" {
        admitted(run.stdin())
    } else {
        open_file(&run.path(argument)).and_then(admitted)
    };
    match read {
        Ok(bytes) => Ok((bytes, None)),
        Err(error) => Err(unreadable(argument, &error)),
    }
}

/// The path from the root that opens the same file as `given` does now. A link in
/// it stays a link, so the shortcut follows it as the path does. `..` goes with the
/// folder before it, as a person reads it, but stays after a link: the system goes
/// from where the link leads, which can be somewhere else.
pub(crate) fn whole(given: &std::path::Path) -> io::Result<std::path::PathBuf> {
    use std::{
        fs,
        path::{Component, PathBuf},
    };
    let mut path = PathBuf::new();
    for part in std::path::absolute(given)?.components() {
        if part != Component::ParentDir {
            path.push(part);
        } else if path.parent().is_some() {
            let folder = path.file_name().is_some()
                && fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
            if !(folder && path.pop()) {
                path.push(part);
            }
        }
    }
    Ok(path)
}

/// The bytes of a file that is the first of ob's words. A pipe or a device is not
/// opened: it may give its text only once, and nobody has said that it is one.
pub(crate) fn file_bytes(argument: &str, run: &Run) -> Result<Vec<u8>, Problem> {
    let path = run.path(argument);
    let other = |meta: std::fs::Metadata| !meta.is_file() && !meta.is_dir();
    if is_device(argument) || std::fs::metadata(&path).is_ok_and(other) {
        let argument = text::name(argument);
        let message = format!("cannot read {argument}: it is a pipe or a device, and no file");
        return Err(unread(Unread::NotReadable, None, message)
            .hint("save the document to a file, or give the pipe to ob invoke".into()));
    }
    (open(path).and_then(admitted)).map_err(|error| unreadable(argument, &error))
}

/// The bytes of a file for a look that may not wait, ask or fetch: of a regular
/// one alone, whose content is on this computer as far as its name and the system
/// say.
pub(crate) fn at_hand(path: &std::path::Path) -> Result<Vec<u8>, NotAtHand> {
    let meta = seen(path)?;
    if !meta.is_file() {
        return Err(NotAtHand::Other);
    }
    let bytes = (open(path).and_then(admitted)).map_err(NotAtHand::Unread)?;
    match bytes.len() > crate::document_limits::BYTES {
        true => Err(NotAtHand::TooLarge),
        false => Ok(bytes),
    }
}
/// Whether every process here finds the same file at a path, whose content is on
/// this computer. A pipe is none, and neither is a name such as `/dev/stdin`, which
/// leads each process to a file of its own, also through a link.
pub(crate) fn is_plain_file(path: &std::path::Path) -> bool {
    if !seen(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    // As many links as a system follows.
    let mut path = path.to_owned();
    for _ in 0..40 {
        let folder = match path.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder,
            _ => std::path::Path::new("."),
        };
        let Ok(folder) = folder.canonicalize() else {
            return false;
        };
        if cfg!(unix) && ["/dev", "/proc"].iter().any(|own| folder.starts_with(own)) {
            return false;
        }
        match std::fs::read_link(&path) {
            Ok(to) => path = folder.join(to),
            // It is no link.
            Err(_) => return true,
        }
    }
    false
}
/// Why [at_hand] or [folder_at_hand] looked at nothing.
#[derive(Debug)]
pub(crate) enum NotAtHand {
    Missing,
    /// On another computer, or with a service that would send it.
    Elsewhere,
    /// Something else than was asked for: a pipe, a device, or a folder for a file.
    Other,
    /// Past the limit for a document, whose start alone says nothing.
    TooLarge,
    Unread(io::Error),
}
/// The names in a folder, under the same rule: to list one that a service keeps
/// would fetch it.
pub(crate) fn folder_at_hand(path: &std::path::Path) -> Result<std::fs::ReadDir, NotAtHand> {
    if !seen(path)?.is_dir() {
        return Err(NotAtHand::Other);
    }
    std::fs::read_dir(path).map_err(NotAtHand::Unread)
}
/// What the system knows of a path on this computer, without opening it.
fn seen(path: &std::path::Path) -> Result<std::fs::Metadata, NotAtHand> {
    seen_with(path, |path| std::fs::metadata(path))
}

fn seen_with(
    path: &std::path::Path,
    metadata: impl FnOnce(&std::path::Path) -> io::Result<std::fs::Metadata>,
) -> Result<std::fs::Metadata, NotAtHand> {
    use std::path::{Component, Prefix};
    if let Some(Component::Prefix(start)) = path.components().next()
        && !matches!(start.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    {
        // A pipe, a device, or a folder of another computer.
        return Err(NotAtHand::Elsewhere);
    }
    let meta = metadata(path).map_err(|error| match error.kind() {
        // Also where a folder on the way to it is a file by now.
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => NotAtHand::Missing,
        _ => NotAtHand::Unread(error),
    })?;
    match is_elsewhere(&meta) {
        true => Err(NotAtHand::Elsewhere),
        false => Ok(meta),
    }
}
/// Whether a service keeps the content, so that to open the file would fetch it.
fn is_elsewhere(_meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        const SF_DATALESS: u32 = 0x4000_0000;
        std::os::macos::fs::MetadataExt::st_flags(_meta) & SF_DATALESS != 0
    }
    #[cfg(windows)]
    {
        // FILE_ATTRIBUTE_OFFLINE, _RECALL_ON_OPEN and _RECALL_ON_DATA_ACCESS.
        const RECALLED: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
        std::os::windows::fs::MetadataExt::file_attributes(_meta) & RECALLED != 0
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    false
}

/// Reads document arguments; the network session starts with the first URL.
/// A discovery read that warns does so as it reads.
pub(crate) struct Reader<'a> {
    network: network::Session,
    warnings: &'a Warnings,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(warnings: &'a Warnings) -> Self {
        Self {
            network: network::Session::default(),
            warnings,
        }
    }

    pub(crate) fn read(&mut self, argument: &str) -> Result<Loaded, Problem> {
        self.versioned(argument)?.loaded(argument)
    }

    pub(crate) fn versioned(&mut self, argument: &str) -> Result<Versioned, Problem> {
        if !is_url(argument) {
            return local_for(argument, self.warnings.run());
        }
        let served = self.network.document(argument)?;
        for warning in served.warnings() {
            self.warnings.warn(warning);
        }
        Ok(Versioned {
            origin: Some(interfaces::served(argument, served.redirected.as_deref())),
            text: served.bytes,
            validation: served.validation,
            by: served.by,
        })
    }

    /// The bytes an argument holds, read once and not judged, for the value
    /// ob validate --at selects in them: a file's or standard input's under
    /// the admission limit a document is read under, a URL's as served, and
    /// for an origin the document its well-known path serves (R1).
    pub(crate) fn bytes(&mut self, argument: &str) -> Result<Vec<u8>, Problem> {
        if !is_url(argument) {
            return Ok(local_bytes(argument, self.warnings.run())?.0);
        }
        if network::is_origin(argument) {
            return Ok(self.versioned(argument)?.text.to_vec());
        }
        let (bytes, moved) = self.network.document_bytes(argument)?;
        if let Some(warning) = moved {
            self.warnings.warn(warning);
        }
        Ok(bytes)
    }
}

/// The name messages give an argument: a URL without its query or fragment,
/// which can hold a secret such as a presigned signature, `<stdin>` for
/// standard input, a path as given.
pub(crate) fn shown_name(argument: &str) -> std::borrow::Cow<'_, str> {
    if is_url(argument) {
        text::public_url(argument)
    } else {
        std::borrow::Cow::Borrowed(name(argument))
    }
}

/// The addresses that this process was given as a shortcut, with what a command to
/// copy has in their place.
static WORDS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Notes that a person gave the address as the shortcut `word`. The address can hold
/// a secret that they did not type now, so ob names the word in its place. Where a
/// file has that name, a command would read the file, so there it is a placeholder.
fn given_as(address: &str, word: &str) {
    let named = if is_here(word) { "<url>" } else { word };
    let mut words = WORDS.lock().unwrap_or_else(PoisonError::into_inner);
    // Context is stored under the address in one spelling, so that is noted too.
    for address in [Some(address.to_owned()), document_key(address).ok()] {
        words.extend(address.map(|address| (address, named.to_owned())));
    }
}
/// What names an address in a command to copy, where it was given as a shortcut.
pub(crate) fn word(argument: &str) -> Option<String> {
    let words = WORDS.lock().unwrap_or_else(PoisonError::into_inner);
    words.get(argument).cloned()
}
/// What the shortcuts that a person gave to this process stand for, with each word.
static SHORTCUTS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Notes that a person gave `target` as the shortcut `word`.
pub(crate) fn given_by_shortcut(target: &str, word: &str) {
    if is_url(target) {
        given_as(target, word);
    }
    // The words of a command that runs inside this process are its caller's, and it
    // asks nobody.
    if !Run::here().is_process() {
        return;
    }
    let mut shortcuts = SHORTCUTS.lock().unwrap_or_else(PoisonError::into_inner);
    shortcuts.insert(target.to_owned(), word.to_owned());
}
/// What the shortcut stands for that a person gave this document as. Whoever types a
/// key for it sees where it is. A path or an address that was typed says so itself.
pub(crate) fn behind_shortcut(argument: &str) -> Option<String> {
    let shortcuts = SHORTCUTS.lock().unwrap_or_else(PoisonError::into_inner);
    let word = shortcuts.get(argument)?;
    Some(format!("{word} stands for {}", label(argument)))
}

/// Whether a command that reads the word reads something of that name here. A link
/// that leads nowhere counts, and so does what ob may not look at: else ob would read
/// or change another file than the one that seems to be meant.
pub(crate) fn is_here(word: &str) -> bool {
    let path = Run::here().path(word).into_owned();
    is_device(word)
        || match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_symlink() => !path.is_dir(),
            Ok(meta) => !meta.is_dir(),
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
}

/// An argument for a command that a person can type: a URL whose query or
/// fragment messages hide is only a placeholder, as in [text::hint_url].
pub(crate) fn typed(argument: &str) -> std::borrow::Cow<'_, str> {
    if let Some(word) = word(argument) {
        word.into()
    } else if is_url(argument) && text::public_url(argument) != argument {
        "<url>".into()
    } else {
        argument.into()
    }
}

/// A document argument as a report gives it: as given, but a URL without
/// the parts that can hold a secret ([text::uncredentialed]), as every
/// message names it.
pub(crate) fn reported(argument: &str) -> std::borrow::Cow<'_, str> {
    if is_url(argument) || other_scheme(argument).is_some() {
        text::uncredentialed(argument)
    } else {
        std::borrow::Cow::Borrowed(argument)
    }
}

/// [shown_name] as text prints it (STYLE S3): controls escaped, so every
/// message that names a document argument names it alike.
pub(crate) fn label(argument: &str) -> std::borrow::Cow<'_, str> {
    if is_url(argument) {
        text::public_url(argument)
    } else {
        text::name(name(argument))
    }
}

/// A judged document, or the refusal of one from another line, which is
/// never judged by 0.2's rules (spine, R2).
pub(crate) fn judge(argument: &str, read: Versioned) -> Result<Loaded, Problem> {
    let name = shown_name(argument);
    match read.validation {
        Ok(validation) => Ok(Loaded {
            name: name.into_owned(),
            text: read.text,
            validation,
            within: None,
            origin: read.origin,
            by: read.by,
        }),
        Err(refusal) => Err(unsupported(&text::name(&name), &refusal)),
    }
}

/// The refusal of a document from another line, which `shown` names as
/// text shows it (STYLE S3).
pub(crate) fn unsupported(shown: &str, refusal: &VersionRefusal) -> Problem {
    let problem = Problem::new(
        Status::Refused,
        "ERR_UNSUPPORTED_VERSION",
        format!(
            "{shown} declares OpenBindings {}, outside the {} line this ob reads, so it is not checked",
            text::visible(refusal.declared()),
            refusal.supported_line
        ),
    );
    // 0.1 is the released line before this one. ob converts nothing from it,
    // so the next step is a new document, where a supported kind allows one.
    if refusal.declared().starts_with("0.1.") {
        return problem
            .hint("ob does not convert 0.1 documents; make a new one from an OpenAPI description with ob init <new-obi>, then ob source add <new-obi> <key> --from <description> --pull".to_owned())
            .hint("ob kind lists the source kinds this ob supports; a 0.1 source that fits none of them has no built-in replacement".to_owned());
    }
    problem.hint("ob help documents says which versions this ob reads".to_owned())
}

/// Whether the refused document is of a line after the one this ob reads, so
/// only a newer ob can have kept it: one record of ob's own state holds it.
pub(crate) fn later(refusal: &VersionRefusal) -> bool {
    let line = |version: &str| {
        let mut parts = version.split('.').map(|part| part.parse::<u64>().ok());
        Some((parts.next()??, parts.next()??))
    };
    // A number too large to read is of no earlier line.
    line(refusal.declared()).is_none_or(|declared| Some(declared) > line(refusal.supported_line))
}

/// How to read a document that needs a sign-in.
pub(crate) const HAND_OVER: &str = "fetch it with a tool that holds the credential, then give ob the file or the document on standard input";

pub(crate) fn gated(requested: &str, status: u16) -> Problem {
    gated_with_hint(requested, status, HAND_OVER.to_owned())
}

pub(crate) fn gated_with_hint(requested: &str, status: u16, hint: String) -> Problem {
    unread(
        Unread::SignIn,
        Some(status),
        format!(
            "{} asks for sign-in ({status}), which ob does not supply",
            text::public_url(requested)
        ),
    )
    .hint(hint)
}

pub(crate) use openbindings_cli::text::is_url;

/// Open a file a person names, to read it. Windows refuses to open a
/// directory as a file with the error it gives for denied access, so there a
/// refusal says what the name is, as reading one says elsewhere (STYLE S4).
pub(crate) fn open(path: impl AsRef<std::path::Path>) -> io::Result<std::fs::File> {
    let path = path.as_ref();
    let opened = crate::storage::patient(|| std::fs::File::open(path));
    #[cfg(windows)]
    if let Err(error) = &opened
        && error.kind() == io::ErrorKind::PermissionDenied
        && std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
    {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    opened
}

/// A concurrent replacement on Windows can make the initial open miss a file
/// present at the same path. Allow one immediate open, before admission and
/// only for ERROR_FILE_NOT_FOUND. Never look up a shortcut again.
#[cfg(any(windows, test))]
fn after_replacement<T>(
    first: io::Result<T>,
    present: impl FnOnce() -> bool,
    open_once: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    match first {
        Err(error) if error.raw_os_error() == Some(2) && present() => open_once(),
        result => result,
    }
}

#[cfg(any(windows, test))]
fn regular_file_here(path: &std::path::Path) -> bool {
    seen_with(path, |path| std::fs::symlink_metadata(path)).is_ok_and(|meta| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                // FILE_ATTRIBUTE_REPARSE_POINT
                return false;
            }
        }
        meta.is_file()
    })
}

/// Whether a path names a device of Windows, such as the pipe `\\.\pipe\x`, or a
/// pipe in another way. The system calls that a file. But it may give its text only
/// once, and to a pipe even a look at it is a reader.
pub(crate) fn is_device(path: &str) -> bool {
    use std::path::{Component, Path, Prefix};
    let Some(Component::Prefix(start)) = Path::new(path).components().next() else {
        return false;
    };
    match start.kind() {
        Prefix::DeviceNS(_) => true,
        // `\\?\pipe\x`, the same with slashes, and `\\computer\pipe\x`.
        Prefix::Verbatim(place) | Prefix::UNC(_, place) | Prefix::VerbatimUNC(_, place) => {
            place.eq_ignore_ascii_case("pipe")
        }
        _ => false,
    }
}

/// Read at most one byte past ob's document admission limit: the SDK
/// judges a longer text by that byte (byte-limit) without the rest.
pub(crate) fn admitted(reader: impl Read) -> io::Result<Vec<u8>> {
    let limit = crate::document_limits::BYTES as u64;
    let mut text = Vec::new();
    reader.take(limit + 1).read_to_end(&mut text)?;
    Ok(text)
}

/// A document argument ob could not read (STYLE S4). An argument that is
/// empty, or written as a URL of a scheme ob does not read, says so whatever
/// error reading it met: that error differs by system, as Windows refuses
/// `ftp://x` as a malformed name where Unix finds no such file.
pub(crate) fn unreadable(argument: &str, error: &io::Error) -> Problem {
    looked_for(argument, file_unreadable(argument, error))
}
/// The same for a file that is no document, which no shortcut stands for.
pub(crate) fn file_unreadable(argument: &str, error: &io::Error) -> Problem {
    let unnamed = argument.is_empty() || other_scheme(argument).is_some();
    if argument != "-" && (unnamed || error.kind() == io::ErrorKind::NotFound) {
        return no_file(argument);
    }
    let source = if argument == "-" {
        "standard input"
    } else {
        argument
    };
    let message = format!("cannot read {}: {}", text::name(source), reason(error));
    unread(Unread::NotReadable, None, message).hint(
        match error.kind() {
            io::ErrorKind::IsADirectory => "give the path of a document inside the directory",
            _ => "give a readable document file or pipe its contents to standard input",
        }
        .into(),
    )
}

/// A document argument that names no file, which reads one way in every
/// command (J19, STYLE S4), also where ob finds it before the command runs:
/// an empty argument says it is empty, and a URL of a scheme ob does not
/// read says which ones it reads, rather than read as a missing file.
pub(crate) fn missing(path: &str) -> Problem {
    looked_for(path, no_file(path))
}
/// A word can be a file or a shortcut. When a command says that it is missing, ob has
/// looked for both ([crate::install::shortcuts::settled]).
fn looked_for(argument: &str, mut problem: Problem) -> Problem {
    let missing = |unread: &ReadFailure| unread.reason == Unread::NotFound;
    if interfaces::is_word(argument)
        && !is_here(argument)
        && problem.unread.as_deref().is_some_and(missing)
    {
        let both = ": there is no file of that name here, and no shortcut";
        problem.message.push_str(both);
    }
    problem
}
fn no_file(path: &str) -> Problem {
    if path.is_empty() {
        let message = "the document argument is empty, so it names no document";
        return unread(Unread::NotFound, None, message.to_owned());
    }
    if let Some(scheme) = other_scheme(path) {
        return unread(
            Unread::NotAUrl,
            None,
            format!(
                "cannot read {}: ob reads http and https URLs, not {} ones",
                text::public_url(path),
                text::visible(scheme)
            ),
        );
    }
    unread(
        Unread::NotFound,
        None,
        format!("{} does not exist", text::name(path)),
    )
    .hint(format!(
        "check the path, or run ob init {} to start a new document",
        text::hint_document(path)
    ))
}

/// The scheme of an argument written as a URL whose scheme is neither http
/// nor https, such as ftp://example.com/x or file:///tmp/x: a scheme (RFC
/// 3986 section 3.1) of two characters or more, so a Windows drive letter
/// is none, followed by `://`.
fn other_scheme(argument: &str) -> Option<&str> {
    let (scheme, _) = argument.split_once("://")?;
    let mut chars = scheme.chars();
    let named = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && scheme.len() >= 2;
    (named && !is_url(argument)).then_some(scheme)
}

/// Whether Windows refused a file because another program has it open and does
/// not share it.
pub(crate) fn in_use(error: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(SHARING_VIOLATION | LOCK_VIOLATION)
        )
}

/// Why a file could not be read, in a few words (STYLE S4): the system's
/// own description otherwise, without its "(os error N)", which would read
/// as a code in the final parenthesis.
pub(crate) fn reason(error: &io::Error) -> String {
    match error.kind() {
        // Its own sentence, whatever the cause it gives.
        _ if crate::output::unwritten(error) => error.to_string(),
        _ if in_use(error) => "another program has it open".to_owned(),
        io::ErrorKind::NotFound => "no such file".to_owned(),
        io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        io::ErrorKind::IsADirectory => "it is a directory".to_owned(),
        _ => {
            let text = error.to_string();
            let Some(code) = error.raw_os_error() else {
                return text;
            };
            // The system's sentence starts with a capital: ob's text does not.
            let text = text
                .strip_suffix(&format!(" (os error {code})"))
                .unwrap_or(&text);
            let mut chars = text.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_lowercase().chain(chars).collect()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_new_open_before_the_first_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("document");
        let missing = || Err(io::Error::from_raw_os_error(2));
        let never = || -> io::Result<std::fs::File> { panic!("another open") };
        for absent in [path.as_path(), folder.path()] {
            let err =
                after_replacement(missing(), || regular_file_here(absent), never).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(2));
        }
        std::fs::write(&path, b"one version").unwrap();
        let file = after_replacement(
            missing(),
            || regular_file_here(&path),
            || std::fs::File::open(&path),
        )
        .unwrap();
        assert_eq!(admitted(file).unwrap(), b"one version");
        let second = after_replacement(missing(), || true, missing).unwrap_err();
        assert_eq!(second.raw_os_error(), Some(2));
        for code in [3, 5, 32, 33] {
            let first = Err(io::Error::from_raw_os_error(code));
            let error =
                after_replacement(first, || panic!("unexpected lookup"), never).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
        }
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(2))
            }
        }
        let opened = after_replacement(
            Ok(Broken),
            || panic!("unexpected lookup"),
            || panic!("another open"),
        );
        assert_eq!(
            opened.and_then(admitted).unwrap_err().raw_os_error(),
            Some(2)
        );
    }

    #[test]
    fn a_command_inside_this_process_gives_no_shortcut_to_its_questions() {
        let target = "/a/folder/of/no/other/test.json";
        Run::silent().within(|| given_by_shortcut(target, "shop"));
        assert_eq!(behind_shortcut(target), None);
        given_by_shortcut(target, "shop");
        let told = format!("shop stands for {target}");
        assert_eq!(behind_shortcut(target), Some(told));
    }

    #[test]
    fn a_plain_file_is_the_same_for_every_process() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("file"), "text").unwrap();
        std::fs::create_dir(at("sub")).unwrap();
        assert!(is_plain_file(&at("file")));
        assert!(is_plain_file(&at("sub/../file")));
        for name in ["sub", "none", "file/none"] {
            assert!(!is_plain_file(&at(name)), "{name}");
        }
        #[cfg(unix)]
        {
            use std::os::{fd::AsRawFd, unix::fs::symlink};
            symlink("../file", at("sub/link")).unwrap();
            symlink(at("sub/link"), at("second")).unwrap();
            assert!(is_plain_file(&at("second")));
            symlink("circle", at("circle")).unwrap();
            assert!(!is_plain_file(&at("circle")));
            // A file by a number of this process, which is another one elsewhere.
            let open = std::fs::File::open(at("file")).unwrap();
            let own = std::path::PathBuf::from(format!("/dev/fd/{}", open.as_raw_fd()));
            assert!(std::fs::metadata(&own).unwrap().is_file());
            symlink(&own, at("own")).unwrap();
            symlink("/dev/fd", at("numbers")).unwrap();
            let number = format!("numbers/{}", open.as_raw_fd());
            for path in [own, at("own"), at(&number)] {
                assert!(!is_plain_file(&path), "{}", path.display());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_pipe_is_known_by_each_of_its_names() {
        for name in [
            r"\\.\pipe\x",
            r"\\.\PIPE\x",
            "//./pipe/x",
            r"\\?\pipe\x",
            r"\\?\Pipe\x",
            "//?/pipe/x",
            r"\\localhost\pipe\x",
            r"\\?\UNC\localhost\pipe\x",
        ] {
            assert!(is_device(name), "{name}");
        }
        for name in [
            r"\\?\C:\pipe\x",
            r"C:\pipe\x",
            r"pipe\x",
            r"\pipe\x",
            r"\\localhost\pipes\x",
            "-",
            "",
        ] {
            assert!(!is_device(name), "{name}");
        }
    }

    #[test]
    fn gated_hint_hands_off_to_a_tool_that_holds_the_credential() {
        let problem = gated("https://example.invalid/.well-known/openbindings", 401);
        assert_eq!(problem.status.code(), 2);
        assert!(problem.message.contains("asks for sign-in (401)"));
        assert_eq!(
            problem.hints,
            [
                "fetch it with a tool that holds the credential, then give ob the file or the document on standard input"
            ]
        );
    }

    /// An empty argument, or a URL of a scheme ob does not read, reads the
    /// same whatever error the system gave for it (Windows gives a malformed
    /// name, os error 123, where Unix gives no such file).
    #[test]
    fn an_unread_argument_that_names_no_file_reads_alike_on_every_system() {
        for error in [
            io::Error::from(io::ErrorKind::NotFound),
            io::Error::from(io::ErrorKind::InvalidFilename),
            io::Error::from(io::ErrorKind::InvalidInput),
            io::Error::from(io::ErrorKind::PermissionDenied),
        ] {
            let problem = unreadable("ftp://user:secret@example.test/x.json", &error);
            assert_eq!(
                problem.message,
                "cannot read ftp://example.test/x.json: ob reads http and https URLs, not ftp ones",
                "{error:?}"
            );
            let problem = unreadable("", &error);
            assert_eq!(
                problem.message, "the document argument is empty, so it names no document",
                "{error:?}"
            );
        }
        // A path keeps the system's reason.
        let denied = unreadable("x.json", &io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(denied.message, "cannot read x.json: permission denied");
    }
}
