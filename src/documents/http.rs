//! R1's direct document URL complements SDK discovery at a bare origin.
use super::{Error, Result};
use crate::{
    obi::{Reader, Versioned},
    text,
};
use openbindings::JsonLimits;
use reqwest::{Client, Url, redirect::Policy};

fn accepts(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
}
pub(super) fn read(path: &str) -> Result<Versioned> {
    let url = Url::parse(path).map_err(|_| Error::usage("invalid document URL"))?;
    if !accepts(&url) {
        return Err(Error::usage(
            "give an HTTP or HTTPS URL without credentials",
        ));
    }
    if url.path() == "/" && url.query().is_none() && url.fragment().is_none() {
        return Ok(Reader::with_document_limit().versioned(path)?);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::usage("cannot start the HTTP client"))?
        .block_on(fetch(url, path))
}
async fn fetch(url: Url, path: &str) -> Result<Versioned> {
    let client = Client::builder()
        .referer(false)
        .redirect(Policy::custom(|hop| {
            if hop.previous().len() > 10 || !accepts(hop.url()) {
                hop.stop()
            } else {
                hop.follow()
            }
        }))
        .build()
        .map_err(|_| Error::usage("cannot start the HTTP client"))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error::usage(format!("cannot read {path}: {}", e.without_url())))?;
    let status = response.status();
    match status.as_u16() {
        401 | 403 => {
            return Err(Error::usage(format!(
                "{path} asks for sign-in ({}), which ob does not supply\nhint: fetch it with a tool that can sign in and keep the result, then give ob the file:\n    curl -sf -H \"Authorization: Bearer $TOKEN\" {} > <file>",
                status.as_u16(),
                text::shell(path)
            )));
        }
        404 => return Err(Error::usage(format!("{path} does not exist"))),
        _ if !status.is_success() => {
            return Err(Error::usage(format!(
                "{path} answered HTTP {}",
                status.as_u16()
            )));
        }
        _ => {}
    }
    let limit = JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::usage(format!("cannot read the response body from {path}")))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(Error::usage(format!(
                "{path} served more than {limit} bytes, the most ob reads from a URL"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Versioned::from_bytes(bytes))
}
