//! The shared reader handles files, stdin and origin discovery. A URL with a
//! resource path, query or fragment names the actual document (R1).
use super::{Problem, Result, trouble};
use crate::{exit::Status, obi};
use openbindings::{Conformance, ConformantDocument, Evidence};
use reqwest::Url;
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
    let name = if url.query().is_some() || url.fragment().is_some() {
        PRIVATE_URL
    } else {
        argument
    };
    crate::document_url::read(argument)
        .map_err(|e| match e {
            crate::error::Error::Command(status, message) => {
                Problem::new(status, "ERR_DOCUMENT_UNREADABLE", message)
            }
            crate::error::Error::Output(e) => e.into(),
        })?
        .loaded(name)
}
