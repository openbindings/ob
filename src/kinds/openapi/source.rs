use super::{http::*, *};
use dynamic_openapi_client::{Document, inspect::Edition};
use openbindings_context::{Context, ContextChallenge};
use serde_json::json;

pub(super) enum LoadError {
    Invalid(Problem),
    Operational(Problem),
    Challenge(ContextChallenge),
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
                    object([("artifact", artifact)]).map_err(LoadError::Operational)?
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
        let outcome = self
            .0
            .send(&request, attempt.0.clone())
            .await
            .map_err(Operational)?;
        complete(&outcome, DOCUMENT_TOO_LARGE).map_err(Operational)?;
        match outcome.status() {
            Some(200..=299) => {
                let bytes = outcome.raw().ok_or(Operational(HTTP))?.to_vec();
                if read == Read::Keep {
                    self.1.0.replace(Some(KeptRead {
                        url: url.to_owned(),
                        token: secret.map(str::to_owned),
                        bytes: bytes.clone(),
                    }));
                }
                Ok(bytes)
            }
            Some(300..=399) => Err(Operational(REDIRECTED)),
            Some(401) if secret.is_none() => {
                let challenge = exact(&json!({"message":"Reading the OpenAPI document requires a bearer token.",
                    "schema":{"type":"object","required":["documentToken"],"properties":{
                        "documentToken":{"type":"string","minLength":1,"writeOnly":true,"title":"Document access token"}}}}))
                    .and_then(|v| ContextChallenge::try_from(v).map_err(|_| CARRIER)).map_err(Operational)?;
                Err(LoadError::Challenge(challenge))
            }
            _ => Err(Operational(Problem(
                "example.openapi.acquisition",
                "The source did not serve an OpenAPI document successfully.",
            ))),
        }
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
