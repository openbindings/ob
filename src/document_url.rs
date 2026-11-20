//! Read explicit HTTP(S) document resources or discover an OBI at a bare origin.
use crate::error::Result;
use crate::obi::{Reader, Versioned};
use crate::resource_http::{self, Http, Purpose};

pub(crate) fn read(path: &str) -> Result<Versioned> {
    let url = resource_http::checked_url(path)?;
    if matches!(url.path().as_str(), "/" | "") && url.query().is_none() && url.fragment().is_none()
    {
        return Ok(Reader::with_document_limit().versioned(path)?);
    }
    Ok(Versioned::from_bytes(
        Http::default().get(path, Purpose::Document)?,
    ))
}
