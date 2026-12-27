//! The shared reader handles files, stdin and URLs (R1).
use super::{Problem, Result, uncoded};
use crate::{exit::Status, obi, output::Warnings, text};
use openbindings::{Conformance, ConformantDocument, RuleStatus};
use reqwest::Url;

/// A delegate's OBI, which must be conformant to be registered, and what
/// was read of it, with the name reports give it (R7). `command` is the command that read it, for
/// its syntax hint, and `placeholder` the argument's name in that command's
/// usage, for a copyable hint when the OBI came from standard input.
pub(super) fn document(
    argument: &str,
    command: &str,
    placeholder: &str,
    supplied: Option<&Supplied<'_>>,
    warnings: &Warnings,
) -> Result<(ConformantDocument, obi::Loaded)> {
    let loaded = read(argument, command, supplied, warnings)?;
    let document = (loaded.validation.conformant())
        .ok_or_else(|| unfit(&loaded, argument, placeholder, "it cannot be registered"))?;
    Ok((document, loaded))
}
/// The refusal of a document that is not conformant, and so what follows.
pub(super) fn unfit(loaded: &obi::Loaded, argument: &str, placeholder: &str, so: &str) -> Problem {
    let (code, verdict, status) = match loaded.validation.report().conclusion {
        Conformance::Undetermined => (
            "ERR_DOCUMENT_UNDETERMINED",
            "undetermined",
            RuleStatus::Inconclusive,
        ),
        _ => (
            "ERR_DOCUMENT_NON_CONFORMANT",
            "non-conformant",
            RuleStatus::Violated,
        ),
    };
    let rules = loaded
        .validation
        .report()
        .rules
        .iter()
        .filter_map(|(rule, e)| (*e == status).then_some(*rule))
        .collect::<Vec<_>>()
        .join(", ");
    let mut problem = Problem::new(
        Status::Refused,
        code,
        format!(
            "{} is {verdict} ({rules}), so {so}",
            text::visible(&loaded.name)
        ),
    )
    .hint(if hides(argument) {
        "save the document locally and run ob validate on the file".into()
    } else {
        format!("{} lists the findings", validate(argument, placeholder))
    });
    problem.details = crate::findings::first(loaded);
    problem.hints.extend(loaded.limit_hint());
    problem
}
/// The hints for an OBI that a tool supplies, so that neither a missing one
/// nor one from another line is the reader's to write with ob init.
pub(super) struct Supplied<'a> {
    /// None where another line's hints are the usual ones.
    pub other_line: Option<&'a str>,
    pub missing: &'a str,
}
/// The ob validate command for the OBI `argument` names: standard input,
/// which cannot be read twice, and a URL whose query may be a secret, by the
/// argument's `placeholder`.
pub(super) fn validate(argument: &str, placeholder: &str) -> String {
    format!("ob validate {}", operand(argument, placeholder))
}
/// Whether a command to copy cannot name the address: the query may be a secret, and
/// no shortcut was given that stands for it.
fn hides(argument: &str) -> bool {
    obi::is_url(argument) && argument.contains(['?', '#']) && obi::word(argument).is_none()
}
/// The argument in another copyable command, as [validate] names it.
pub(super) fn operand(argument: &str, placeholder: &str) -> String {
    if hides(argument) {
        crate::text::shell(placeholder)
    } else {
        crate::validate::operand(argument, placeholder)
    }
    .into_owned()
}

fn read(
    argument: &str,
    command: &str,
    supplied: Option<&Supplied<'_>>,
    warnings: &Warnings,
) -> Result<obi::Loaded> {
    let scheme = argument.split_once("://").map(|(scheme, _)| scheme);
    let is_http =
        scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    if !is_http
        && scheme.is_some()
        && let Ok(mut url) = Url::parse(argument)
    {
        // Never echo credentials, a query or a fragment.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.set_fragment(None);
        return Err(uncoded(format!(
            "{} is not an http or https URL",
            text::visible(url.as_str())
        ))
        .hint(format!("ob {command} --help shows the syntax")));
    }
    obi::Reader::new(warnings)
        .read(argument)
        .map_err(|mut error| {
            error.message = text::visible(&error.message).into_owned();
            let Some(supplied) = supplied else {
                return error;
            };
            if error.code == "ERR_UNSUPPORTED_VERSION" {
                if let Some(hint) = supplied.other_line {
                    error.hints = vec![hint.to_owned()];
                }
            } else if !obi::is_url(argument)
                && error
                    .unread
                    .as_ref()
                    .is_some_and(|unread| unread.reason == obi::Unread::NotFound)
            {
                error.hints = vec![supplied.missing.to_owned()];
            }
            error
        })
}
