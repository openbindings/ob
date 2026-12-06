//! Facts about the final response available to the host transport.
use crate::kinds::Exchange;
use openbindings_openapi::{Outcome, transport::PreparedRequest};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::kinds) struct ResponseFacts {
    pub(super) insufficient_scope: Option<Vec<String>>,
    pub(super) empty_note: Option<String>,
    pub(super) media_type: Option<String>,
}

pub fn observe_openapi_response(request: &PreparedRequest, outcome: &Outcome) {
    let mut types = outcome
        .headers()
        .into_iter()
        .flatten()
        .filter(|h| h.name().eq_ignore_ascii_case("content-type"));
    let media_type = types
        .next()
        .filter(|_| types.next().is_none())
        .and_then(|h| std::str::from_utf8(h.value()).ok())
        .map(|media| Exchange::field_display()(media));
    Exchange::set_response(ResponseFacts {
        media_type,
        empty_note: empty_note(request, outcome),
        insufficient_scope: (outcome.status() == Some(403)
            && insufficient_scope(
                outcome
                    .headers()
                    .into_iter()
                    .flatten()
                    .filter(|h| h.name().eq_ignore_ascii_case("www-authenticate"))
                    .map(|h| h.value()),
            ))
        .then(|| declared_scopes(request)),
    });
}

fn empty_note(request: &PreparedRequest, outcome: &Outcome) -> Option<String> {
    let status = outcome.status()?;
    if request.method().as_str() == "HEAD"
        || !(200..300).contains(&status)
        || !outcome.raw()?.is_empty()
    {
        return None;
    }
    let declaration = match request.response_declaration(status) {
        Some((key, response)) => {
            let has_content = response
                .get("content")
                .is_some_and(|c| c.members().is_some_and(|mut m| m.next().is_some()));
            if !has_content {
                return None;
            }
            if key == "default" {
                "the description does not declare this status"
            } else {
                "the description declares content for this status"
            }
        }
        None => "the description does not declare this status",
    };
    Some(format!(
        "status {status} returned no content ({declaration})"
    ))
}

// Only the matched Bearer error is retained. Other parameters can contain
// arbitrary text, including credentials echoed by the server.
fn insufficient_scope<'a>(fields: impl IntoIterator<Item = &'a [u8]>) -> bool {
    let mut bearer = false;
    for field in fields {
        let mut quoted = false;
        let mut escaped = false;
        let challenges = field.split(|&byte| {
            if escaped {
                escaped = false;
            } else if quoted && byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = !quoted;
            }
            byte == b',' && !quoted
        });
        for part in challenges {
            let part = part.trim_ascii();
            if part.is_empty() {
                continue;
            }
            let end = part
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'=')
                .unwrap_or(part.len());
            let (name, rest) = part.split_at(end);
            let rest = rest.trim_ascii_start();
            let param = if rest.starts_with(b"=") {
                part
            } else {
                bearer = name.eq_ignore_ascii_case(b"Bearer");
                rest
            };
            if bearer
                && let Some(eq) = param.iter().position(|b| *b == b'=')
                && param[..eq].trim_ascii_end().eq_ignore_ascii_case(b"error")
                && matches!(
                    param[eq + 1..].trim_ascii(),
                    b"insufficient_scope" | br#""insufficient_scope""#
                )
            {
                return true;
            }
        }
    }
    false
}

fn declared_scopes(request: &PreparedRequest) -> Vec<String> {
    use dynamic_openapi_client::inspect::SecurityScheme;
    let Ok(description) = request.operation().describe() else {
        return vec![];
    };
    let carried = request.credential_schemes();
    // OA31-097 takes the first alternative with this set of scheme names.
    let elected = description.security.into_iter().find(|a| {
        a.undefined_schemes.is_empty()
            && a.requirements.len() == carried.len()
            && a.requirements
                .iter()
                .all(|r| carried.binary_search(&r.name).is_ok())
    });
    elected
        .into_iter()
        .flat_map(|a| a.requirements)
        .filter(|r| {
            matches!(
                r.scheme,
                SecurityScheme::OAuth2 { .. } | SecurityScheme::OpenIdConnect { .. }
            )
        })
        .flat_map(|r| r.scopes)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_error_belongs_to_its_authentication_scheme() {
        for (fields, matched) in [
            (vec![r#"bEaReR error="insufficient_scope""#], true),
            (
                vec![
                    r#"Basic realm="one", Bearer realm="two,three""#,
                    "error = insufficient_scope",
                ],
                true,
            ),
            (vec![r#"Basic error="insufficient_scope""#], false),
            (
                vec![r#"Bearer realm="one", Basic error="insufficient_scope""#],
                false,
            ),
            (
                vec![
                    r#"Bearer realm="quoted \"text, error=insufficient_scope", error="invalid_token""#,
                ],
                false,
            ),
            (vec!["Bearer error_description=insufficient_scope"], false),
            (vec!["Bearer error=INSUFFICIENT_SCOPE"], false),
        ] {
            assert_eq!(
                insufficient_scope(fields.iter().map(|s| s.as_bytes())),
                matched,
                "{fields:?}"
            );
        }
    }
}
