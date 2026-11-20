//! The shared reader handles files, stdin and origin discovery. A URL with a
//! resource path, query or fragment names the actual document (R1).
use super::{Problem, Result, trouble};
use crate::{exit::Status, obi};
use openbindings::{Conformance, ConformantDocument, Evidence, JsonLimits};
use reqwest::{StatusCode, Url};
pub(super) fn document(argument: &str) -> Result<ConformantDocument> {
    let loaded = read(argument)?;
    loaded.validation.conformant().ok_or_else(|| {
        let (code, reason, status) = match loaded.validation.report().conclusion {
            Conformance::Undetermined => (
                "ERR_DOCUMENT_UNDETERMINED",
                "has undetermined conformance",
                Evidence::Inconclusive,
            ),
            _ => (
                "ERR_DOCUMENT_NON_CONFORMANT",
                "does not conform",
                Evidence::Violated,
            ),
        };
        let rules = loaded
            .validation
            .report()
            .evidence
            .iter()
            .filter_map(|(rule, e)| (*e == status).then_some(*rule))
            .collect::<Vec<_>>()
            .join(", ");
        Problem::new(
            Status::Refused,
            code,
            format!("{} {reason} ({rules})", crate::text::visible(&loaded.name)),
        )
        .hint(if loaded.name == PRIVATE_URL {
            "save the document locally and run ob validate on the file".into()
        } else {
            format!(
                "ob validate {}",
                crate::text::shell(&crate::text::visible(argument))
            )
        })
    })
}

const PRIVATE_URL: &str = "the supplied document URL";

fn read(argument: &str) -> Result<obi::Loaded> {
    let scheme = argument.split_once("://").map(|(scheme, _)| scheme);
    let is_http =
        scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    if !is_http {
        if scheme.is_some() && Url::parse(argument).is_ok() {
            return Err(trouble("a document URL must use http or https"));
        }
        return obi::Reader::default().read(argument).map_err(|mut error| {
            error.message = crate::text::visible(&error.message).into_owned();
            error
        });
    }
    if argument.chars().any(char::is_control) {
        return Err(trouble("invalid document URL"));
    }
    let url = Url::parse(argument).map_err(|_| trouble("invalid document URL"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(trouble("a document URL cannot contain credentials"));
    }
    if url.path() == "/" && url.query().is_none() && url.fragment().is_none() {
        return obi::Reader::for_document_limit()?.read(argument);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // A query can contain signed tokens. Do not repeat it in version and rule diagnostics.
    let name = if url.query().is_some() || url.fragment().is_some() {
        PRIVATE_URL
    } else {
        url.as_str()
    };
    let name = name.to_owned();
    let bytes = runtime.block_on(fetch(url))?;
    obi::from_bytes(&name, bytes)
}

async fn fetch(url: Url) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() > openbindings_http_discovery::MAX_REDIRECTS
                || !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| trouble("cannot initialize HTTP client"))?;
    let mut response = client
        .get(url)
        .header(reqwest::header::ACCEPT, openbindings_http_discovery::ACCEPT)
        .send()
        .await
        .map_err(|_| trouble("cannot fetch the delegate OBI"))?;
    check_status(response.status())?;
    let mut bytes = Vec::new();
    let limit = JsonLimits::default().max_bytes;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| trouble("cannot read document response body"))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(trouble("delegate OBI exceeds the SDK document size limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) fn check_status(status: StatusCode) -> Result<()> {
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(trouble(format!(
            "the document URL asks for sign-in ({})",
            status.as_u16()
        ))
        .hint(
            "fetch it with a tool that can sign in and give ob the file or standard input"
                .to_owned(),
        ));
    }
    if !status.is_success() {
        return Err(trouble(format!(
            "cannot read the delegate OBI: HTTP {}",
            status.as_u16()
        )));
    }
    Ok(())
}
