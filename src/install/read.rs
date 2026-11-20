//! The shared reader handles files, stdin and URLs (R1).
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
        .hint(if obi::is_url(argument) && argument.contains(['?', '#']) {
            "save the document locally and run ob validate on the file".into()
        } else {
            format!(
                "ob validate {}",
                crate::text::shell(&crate::text::visible(argument))
            )
        })
    })
}

fn read(argument: &str) -> Result<obi::Loaded> {
    let scheme = argument.split_once("://").map(|(scheme, _)| scheme);
    let is_http =
        scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    if !is_http && scheme.is_some() && Url::parse(argument).is_ok() {
        return Err(trouble("a document URL must use http or https"));
    }
    obi::Reader::default().read(argument).map_err(|mut error| {
        error.message = crate::text::visible(&error.message).into_owned();
        error
    })
}
