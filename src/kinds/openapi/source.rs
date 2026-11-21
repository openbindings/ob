use super::{http::*, *};
use dynamic_openapi_client::{Document, inspect::Edition};
use openbindings_context::{Context, ContextChallenge};
use serde_json::json;

pub(super) enum LoadError {
    Invalid(Problem),
    /// The document could not be read: the code, and a message naming the
    /// host and port and what happened.
    Operational(Problem, String),
    Challenge(ContextChallenge),
}

impl LoadError {
    fn operational(p: Problem) -> Self {
        Self::Operational(p, p.1.into())
    }
}

/// Whether a live document read is kept for the invocation that follows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Read {
    /// Check and pull read afresh.
    Fresh,
    /// Preflight reads afresh and keeps the bytes.
    Keep,
    /// Invocation uses the kept read once if it is for the same URL and
    /// document token, and otherwise reads afresh; it discards the kept read.
    Take,
}

/// The document a preflight read, for the one invocation that follows it.
#[derive(Default)]
pub(super) struct Kept(std::cell::RefCell<Option<KeptRead>>);

struct KeptRead {
    url: String,
    token: Option<String>,
    bytes: Vec<u8>,
}

pub(super) struct Loaded {
    pub doc: Document,
    pub data: JsonValue,
    pub description: String,
    pub origin: Option<String>,
}

impl<T: Transport> OpenApi<T> {
    pub(super) async fn load(
        &self,
        kind: &str,
        data: Option<JsonValue>,
        context: Option<&Context>,
        embedded_base: Option<&str>,
        read: Read,
    ) -> std::result::Result<Loaded, LoadError> {
        use LoadError::Invalid;
        if kind != KIND {
            return Err(Invalid(DATA));
        }
        let data = data.ok_or(Invalid(DATA))?;
        let mut members = data.view().members().ok_or(Invalid(DATA))?;
        if members.len() != 1 {
            return Err(Invalid(DATA));
        }
        let member = members.next().ok_or(Invalid(DATA))?;
        match member.name.as_str() {
            Some("artifact") => {
                let artifact = member.value.to_owned();
                let doc = admit(artifact.bytes(), embedded_base).map_err(Invalid)?;
                loaded(doc, data.clone(), None).map_err(Invalid)
            }
            Some(name @ ("origin" | "fetch")) => {
                let url = member.value.as_str().ok_or(Invalid(DATA))?;
                let bytes = self.read_url(url, context, read).await?;
                let keep_origin = name == "origin";
                let base = Some(url);
                let doc = admit(&bytes, base).map_err(Invalid)?;
                let completed = if keep_origin {
                    data.clone()
                } else {
                    // The engine's JSON representation: the exact JSON, or a
                    // YAML document's JSON equivalent.
                    let artifact =
                        JsonValue::parse(doc.root().raw()).map_err(|_| Invalid(ARTIFACT))?;
                    object([("artifact", artifact)]).map_err(LoadError::operational)?
                };
                loaded(doc, completed, base.map(str::to_owned)).map_err(Invalid)
            }
            _ => Err(Invalid(DATA)),
        }
    }

    async fn read_url(
        &self,
        url: &str,
        context: Option<&Context>,
        read: Read,
    ) -> std::result::Result<Vec<u8>, LoadError> {
        use LoadError::{Invalid, Operational};
        let secret = context
            .and_then(|ctx| ctx.value().value().get("documentToken"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        if read == Read::Take
            && let Some(kept) = self.1.0.take()
            && kept.url == url
            && kept.token.as_deref() == secret
        {
            return Ok(kept.bytes);
        }
        let attempt = Attempt::default();
        let request = artifact_request(url, secret, attempt.0.clone()).map_err(Invalid)?;
        let at = authority(url);
        let outcome = self
            .0
            .send(&request, attempt.0.clone())
            .await
            .map_err(|p| Operational(p, "The HTTP client could not start.".into()))?;
        if let Some(gap) = gap(&outcome) {
            let message = match gap {
                Gap::NotSent => format!(
                    "The HTTP transport cannot send the request for the OpenAPI document to {at} exactly as written."
                ),
                Gap::NoConnection => {
                    format!("{CONNECT} {at} to read the OpenAPI document.")
                }
                Gap::Timeout => {
                    format!("{at} did not send the OpenAPI document in time: {DEADLINES_IN_WORDS}.")
                }
                Gap::Failed => format!(
                    "Reading the OpenAPI document from {at} failed before a response arrived."
                ),
                Gap::TooLarge => {
                    format!("The OpenAPI document from {at} exceeds the 4 MiB limit.")
                }
                Gap::Incomplete => format!("The OpenAPI document from {at} arrived incomplete."),
                Gap::Coding => format!(
                    "{at} sent the OpenAPI document with a content coding, which this kind does not decode."
                ),
            };
            let code = match gap {
                Gap::TooLarge => DOCUMENT_TOO_LARGE,
                Gap::NoConnection => UNREACHABLE,
                _ => HTTP,
            };
            return Err(Operational(code, message));
        }
        match outcome.status() {
            Some(200..=299) => {
                let bytes = outcome
                    .raw()
                    .ok_or_else(|| LoadError::operational(HTTP))?
                    .to_vec();
                if read == Read::Keep {
                    self.1.0.replace(Some(KeptRead {
                        url: url.to_owned(),
                        token: secret.map(str::to_owned),
                        bytes: bytes.clone(),
                    }));
                }
                Ok(bytes)
            }
            Some(status @ 300..=399) => Err(Operational(
                REDIRECTED,
                format!(
                    "{at} redirected the request for the OpenAPI document (HTTP {status}), and this kind does not follow redirects. Use the URL it redirects to."
                ),
            )),
            Some(401) if secret.is_none() => {
                let challenge = exact(&json!({"message":"Reading the OpenAPI document requires a bearer token.",
                    "schema":{"type":"object","required":["documentToken"],"properties":{
                        "documentToken":{"type":"string","minLength":1,"writeOnly":true,"title":"Document access token"}}}}))
                    .and_then(|v| ContextChallenge::try_from(v).map_err(|_| CARRIER)).map_err(LoadError::operational)?;
                Err(LoadError::Challenge(challenge))
            }
            status => Err(Operational(
                ACQUISITION,
                format!(
                    "{at} answered HTTP {} instead of serving the OpenAPI document.",
                    status.unwrap_or_default()
                ),
            )),
        }
    }
}

/// The last embedded document read for a binding check, so the bindings of
/// one source share one parse.
#[derive(Default)]
pub(super) struct Embedded(std::cell::RefCell<Option<(Vec<u8>, Document)>>);

impl Embedded {
    /// `f` of the document source data embeds; None for other source data,
    /// or a document the kind does not admit (its source check says why).
    pub(super) fn with<R>(&self, data: &JsonValue, f: impl FnOnce(&Document) -> R) -> Option<R> {
        let mut members = data.view().members()?;
        if members.len() != 1 {
            return None;
        }
        let member = members.next()?;
        if member.name.as_str() != Some("artifact") {
            return None;
        }
        let artifact = member.value.to_owned();
        let mut kept = self.0.borrow_mut();
        if kept
            .as_ref()
            .is_none_or(|(bytes, _)| bytes != artifact.bytes())
        {
            let doc = admit(artifact.bytes(), None).ok()?;
            *kept = Some((artifact.bytes().to_vec(), doc));
        }
        kept.as_ref().map(|(_, doc)| f(doc))
    }
}

fn admit(bytes: &[u8], base: Option<&str>) -> Result<Document> {
    // The engine detects JSON or YAML and loads YAML through its
    // JSON-compatible profile.
    if bytes.len() > MAX_BYTES {
        return Err(DOCUMENT_TOO_LARGE);
    }
    let doc = Document::parse(bytes, base, engine_limits())
        .map_err(|e| limit(&e, DOCUMENT_TOO_LARGE, DOCUMENT_TOO_DEEP, ARTIFACT))?;
    if doc.edition().ok() != Some(Edition::OpenApi31) {
        return Err(ARTIFACT);
    }
    let root = doc.root();
    if !["paths", "webhooks", "components"]
        .iter()
        .any(|name| root.get(name).is_some())
        || ["paths", "webhooks", "components"]
            .iter()
            .filter_map(|name| root.get(name))
            .any(|v| v.members().is_none())
    {
        return Err(ARTIFACT);
    }
    Ok(doc)
}

fn loaded(doc: Document, data: JsonValue, origin: Option<String>) -> Result<Loaded> {
    let info = doc.root().get("info").ok_or(ARTIFACT)?;
    let title = info.get("title").ok_or(ARTIFACT)?;
    let version = info.get("version").ok_or(ARTIFACT)?;
    let description = format!(
        "{} {}",
        title.as_str().ok_or(ARTIFACT)?,
        version.as_str().ok_or(ARTIFACT)?
    );
    Ok(Loaded {
        doc,
        data,
        description,
        origin,
    })
}
