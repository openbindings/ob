use super::qualified;
use crate::kinds::{CallEnd, CallHints, Content, Exchange, Explanation, Response};
use openbindings_openapi::{Diagnostic, OpenApi, OpenApiDiagnostic, Preflight, Transport};
use serde_json::{Map, json};
use std::error::Error;

pub(super) fn explain<T: Transport>(
    api: &OpenApi<T>,
    end: CallEnd<'_>,
    hints: Option<&dyn CallHints>,
) -> Explanation {
    match end {
        CallEnd::Invocation {
            error,
            control,
            completed_without_output,
        } => {
            let diagnostic = control.diagnostic();
            let diagnostic = diagnostic
                .as_deref()
                .and_then(|d| d.downcast_ref::<OpenApiDiagnostic>());
            let mut exchange = Exchange::current().unwrap_or_default();
            if let Some(response) = diagnostic.and_then(OpenApiDiagnostic::response) {
                let proxy = exchange
                    .hops
                    .last()
                    .filter(|_| response.status() == 407)
                    .and_then(|hop| hop.proxy.clone());
                exchange.diagnosed = Exchange::masked_response(Response {
                    origin: response.origin(),
                    status: response.status(),
                    reason: diagnostic.map(ToString::to_string).as_deref(),
                    retry_after: response.retry_after(),
                    content: response.content(),
                    proxy,
                    credentials: Some("/credentials"),
                })
                .map(Box::new);
            }
            let unmapped = error.is_some_and(|e| e.code() == "openbindings.openapi.status");
            let mut explanation = exchange.explanation(error, unmapped, hints);
            if completed_without_output && let Some(note) = Exchange::response_facts().empty_note {
                explanation.note = Some(exchange.status_line(note));
            }
            if let Some(d) = diagnostic {
                describe(d, &exchange, hints, &mut explanation);
            } else if explanation.rejected.is_some() {
                explanation.diagnostic = Some(exchange_fields(&exchange));
            }
            if error.is_some_and(|e| e.context_required().is_some())
                && let [hop] = exchange.hops.as_slice()
                && hop.status == Some(401)
            {
                explain_unauthorized(&mut explanation, &mut exchange);
            }
            if explanation.rejected.is_some() {
                if let (Some(fields), Some(hop)) =
                    (&mut explanation.diagnostic, exchange.rejected())
                {
                    fields.insert(
                        "schemes".into(),
                        hop.credentials.iter().map(|c| c.scheme.as_str()).collect(),
                    );
                }
                explanation.details.extend(explanation.note.clone());
            }
            explain_scope(&mut explanation, &exchange, error.is_none());
            explanation
        }
        CallEnd::WithheldOutput => {
            let exchange = Exchange::current().unwrap_or_default();
            let mut explanation = Explanation {
                details: exchange.said().into_iter().collect(),
                note: exchange.redirected_content(),
                diagnostic: exchange.hops.last().map(|_| exchange_fields(&exchange)),
                ..Default::default()
            };
            explain_scope(&mut explanation, &exchange, false);
            if let Some(hints) = hints
                && let Some(command) = hints.add_source()
            {
                let location = hints
                    .source_location("location")
                    .unwrap_or_else(|| "DESCRIPTION".into());
                explanation.hints.push(format!(
                    "if the service no longer matches its description, {command} --from {location} --location {location} --replace --dry-run compares the current description with the stored copy"
                ));
            }
            explanation
        }
        CallEnd::Preflight(request, control) => {
            let mut explanation = Explanation::default();
            if let Ok(Preflight::Refused(reason)) = api.preflight_details(request, control) {
                describe(
                    &reason.into(),
                    &Exchange::default(),
                    hints,
                    &mut explanation,
                );
            }
            explanation
        }
    }
}

fn explain_unauthorized(explanation: &mut Explanation, exchange: &mut Exchange) {
    explanation.request_rejected = Some("needs credentials after the service answered 401");
    let facts = Exchange::response_facts();
    let fields = explanation
        .diagnostic
        .get_or_insert_with(|| exchange_fields(exchange));
    if let Some(unauthorized) = facts.unauthorized {
        exchange.diagnosed = Some(unauthorized.response);
        if !unauthorized.authenticate.is_empty() {
            for value in &unauthorized.authenticate {
                explanation
                    .details
                    .push(format!("WWW-Authenticate: {value}"));
            }
            fields.insert("wwwAuthenticate".into(), unauthorized.authenticate.into());
        }
        if unauthorized.invalid_token {
            fields.insert("bearerError".into(), "invalid_token".into());
        }
        if let Some(d) = &exchange.diagnosed {
            if let Some(value) = &d.retry_after {
                fields.insert("retryAfter".into(), value.text.clone().into());
            }
            if let Some(content) = &d.content {
                if let Some(media) = facts.media_type {
                    fields.insert("mediaType".into(), media.into());
                }
                let length = match content {
                    Content::Text(shown) => {
                        fields.insert("content".into(), shown.text.clone().into());
                        shown.bytes
                    }
                    Content::Octets(bytes) => *bytes,
                };
                fields.insert("contentLength".into(), length.into());
            }
        }
    }
    if explanation.rejected.is_none() {
        explanation.details.splice(0..0, exchange.said());
    }
    explanation.details.extend(exchange.content());
}

fn explain_scope(explanation: &mut Explanation, exchange: &Exchange, success: bool) {
    let Some(scopes) = Exchange::response_facts().insufficient_scope else {
        return;
    };
    let mut line = "the server reported insufficient_scope for the bearer token".to_owned();
    if !scopes.is_empty() {
        let names: Vec<_> = scopes.iter().map(|s| crate::text::quoted(s)).collect();
        line.push_str(&format!(" (declared scopes: {})", names.join(", ")));
    }
    if success {
        explanation.note = Some(match explanation.note.take() {
            Some(note) => format!("{line} ({note})"),
            None => line,
        });
    } else {
        explanation.details.push(line);
        let fields = explanation
            .diagnostic
            .get_or_insert_with(|| exchange_fields(exchange));
        fields.insert("bearerError".into(), "insufficient_scope".into());
        fields.insert("scopes".into(), scopes.into());
    }
}

fn exchange_fields(exchange: &Exchange) -> Map<String, serde_json::Value> {
    let mut fields = Map::new();
    if let Some(hop) = exchange.hops.last() {
        if let Some(status) = hop.status {
            fields.insert("status".into(), status.into());
        }
        fields.insert("origin".into(), hop.origin.clone().into());
        if let Some(request) = &exchange.request {
            fields.insert("request".into(), request.clone().into());
        }
        if let Some(proxy) = &hop.proxy {
            fields.insert("proxy".into(), proxy.clone().into());
        }
        if let Some(first) = exchange.hops.first().filter(|h| h.origin != hop.origin) {
            fields.insert("redirectedFrom".into(), first.origin.clone().into());
        }
        if let Some(bound) = hop.bound {
            if let crate::kinds::Bound::Request(deadline) = bound {
                fields.insert("limit".into(), "request-deadline".into());
                fields.insert("limitSeconds".into(), deadline.as_secs_f64().into());
            }
            fields.insert("hostLimit".into(), bound.words(hop.status.is_some()).into());
        }
    }
    fields
}

fn describe(
    diagnostic: &OpenApiDiagnostic,
    exchange: &Exchange,
    hints: Option<&dyn CallHints>,
    explanation: &mut Explanation,
) {
    let mut fields = exchange_fields(exchange);
    let message = diagnostic.to_string();
    let mut words = message.clone();
    if let Some(refusal) = diagnostic.refusal() {
        let code = refusal.code();
        fields.insert("reason".into(), qualified(code).into());
        words = format!("{code}: {message}");
        if code == "credentials-origin-invalid"
            && let Some(key) = hints
                .and_then(CallHints::context)
                .and_then(|context| super::invalid_credential_origins(context).next())
        {
            explanation
                .details
                .push(format!("credentials key: {}", crate::text::quoted(&key)));
            fields.insert("credentialOrigin".into(), key.into());
        }
        if let Some(class) = diagnostic.class() {
            fields.insert("class".into(), class.as_str().into());
            explanation
                .details
                .push(format!("refusal class: {}", class.as_str()));
        }
        if let Some(hints) = hints {
            match code {
                "target-absent" | "member-map-unusable" => {
                    explanation.hints.push(hints.check_source())
                }
                "document-retrieval-unimplemented" => {
                    if let (Some(command), Some(location)) =
                        (hints.add_source(), hints.source_location("location"))
                    {
                        explanation.hints.push(embedding_hint(&location, |from| {
                            format!("{command}{from} --replace")
                        }));
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(limit) = diagnostic.limit() {
        fields.insert("limit".into(), limit.into());
        if !words.contains(limit) {
            explanation.details.push(format!("limit: {limit}"));
        }
    }
    if let Some(cause) = diagnostic
        .source()
        .and_then(|e| e.downcast_ref::<Diagnostic>())
    {
        let code = format!("{:?}", cause.code());
        // The adapter words the client's code and structured reason for a
        // person, without raw host data.
        let cause = diagnostic
            .client_message()
            .unwrap_or_else(|| cause.to_string());
        let mut client = json!({"code": code, "message": cause});
        // The native client supplies these fixed categories beside its error.
        // Other host detail can contain arbitrary text.
        let reason = match exchange.hops.last().and_then(|hop| hop.failure.as_deref()) {
            Some("request dispatch failed") => Some("request-dispatch-failed"),
            Some("DNS resolution failed") => Some("dns-resolution"),
            Some("connection refused") => Some("connection-refused"),
            Some("TLS establishment failed") => Some("tls-establishment"),
            Some(crate::kinds::CONNECT_FAILED) => Some("connection-or-tls"),
            Some("request deadline exceeded") => Some("request-deadline"),
            Some("response body deadline exceeded") => Some("response-body-deadline"),
            Some("response body delivery failed") => Some("response-body-delivery"),
            _ => exchange.stop_reason,
        };
        if let Some(reason) = reason {
            client["reason"] = reason.into();
        }
        fields.insert("clientCause".into(), client);
        if !message.contains(&cause) {
            explanation.details.push(format!("client cause: {cause}"));
        }
    }
    if let Some(response) = diagnostic.response() {
        fields.insert("status".into(), response.status().into());
        fields.insert("origin".into(), response.origin().into());
        if let Some(origin) = response.redirect_origin() {
            fields.insert("redirectOrigin".into(), origin.into());
            explanation
                .details
                .push(format!("redirect destination: {origin}"));
        }
        if let Some(d) = &exchange.diagnosed {
            if let Some(field) = &d.retry_after {
                fields.insert("retryAfter".into(), field.text.clone().into());
                if field.cut() {
                    fields.insert("retryAfterLength".into(), field.bytes.into());
                }
            }
            if let Some(content) = &d.content {
                if let Some(media) = Exchange::response_facts().media_type {
                    fields.insert("mediaType".into(), media.into());
                }
                if let Content::Text(shown) = content {
                    fields.insert("content".into(), shown.text.clone().into());
                }
                if let Some(length) = response.content_length() {
                    fields.insert("contentLength".into(), length.into());
                }
            }
        }
    }
    // Keep the host's request, route and dispatch evidence beside the kind's words.
    match &explanation.words {
        Some(_) if exchange.stop_reason.is_some() => {}
        Some(_) if exchange.diagnosed.is_none() => explanation.details.insert(0, words),
        None => explanation.words = Some(words),
        _ => {}
    }
    explanation.diagnostic = Some(fields);
}

/// The source command supplies a quoted location and its other operands.
pub fn embedding_hint(location: &str, add: impl FnOnce(&str) -> String) -> String {
    let command = add(&format!(" --from {location}"));
    format!("--from fetches the description at the location and embeds it:\n    {command}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::{Bound, Hop};
    use std::time::Duration;

    #[test]
    fn only_a_request_deadline_sets_the_host_deadline_fields() {
        for bound in [None, Some(Bound::Request(Duration::from_secs(30)))] {
            let exchange = Exchange {
                hops: vec![Hop {
                    origin: "https://api.test".into(),
                    status: None,
                    dispatched: true,
                    failure: None,
                    bound,
                    credentials: vec![],
                    proxy: None,
                }],
                ..Default::default()
            };
            let fields = exchange_fields(&exchange);
            assert_eq!(
                fields.get("limit"),
                bound.map(|_| json!("request-deadline")).as_ref()
            );
            assert_eq!(
                fields.get("limitSeconds"),
                bound.map(|_| json!(30.0)).as_ref()
            );
        }
    }
}
