use super::{description::forms, qualified, response::RedirectLocation};
use crate::kinds::{
    CONNECT_FAILED, CONTENT_SHOWN, Hop,
    exchange::{MessageMask, OBSERVATION_STOPPED},
};
use crate::kinds::{
    CallEnd, CallHints, Content, Exchange, Explanation, ProtectedChoice, RedirectConsent, Rejected,
    Response,
};
use crate::text::Alike;
use dynamic_openapi_client::Operation;
use openbindings::{Document, JsonRef, JsonValue};
use openbindings_context::ContextChallenge;
use openbindings_openapi::{
    Diagnostic, OpenApi, OpenApiDiagnostic, Preflight, ResponseDiagnostics, ResponseReason,
    Transport,
    diagnostics::{Code, DiagnosticReason, LimitKind},
};
use serde_json::{Map, json};
use std::{borrow::Cow, collections::BTreeSet, error::Error, ops::Range};

pub(super) fn binding_diagnostic(
    data: openbindings::JsonRef<'_>,
) -> Option<Map<String, serde_json::Value>> {
    let (_, method) = super::description::binding_method(data)?;
    Some(Map::from_iter([("method".into(), method.as_str().into())]))
}

pub(super) fn explain<T: Transport>(
    api: &OpenApi<T>,
    end: CallEnd<'_>,
    hints: Option<&dyn CallHints>,
) -> Explanation {
    let mask = MessageMask::for_call(
        hints
            .and_then(CallHints::context)
            .and_then(|ctx| ctx.get("credentials")),
    );
    let mut explained = match end {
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
            // The client can enter its send callback and still fail to connect.
            // The host's wire evidence distinguishes that from a sent request.
            let unsent_hop = exchange
                .hops
                .last()
                .is_some_and(|hop| !hop.dispatched && hop.status.is_none())
                && exchange.sent_requests.last().is_some_and(|previous| {
                    matches!(previous.status, Some(301 | 302 | 303 | 307 | 308))
                });
            if let Some(diagnostic) = diagnostic.filter(|d| d.redirect_not_sent() || unsent_hop) {
                return stopped_redirect(diagnostic, &exchange, &mask);
            }
            let credential_request = error.is_some_and(|e| e.context_required().is_some())
                && matches!(exchange.hops.as_slice(), [hop] if hop.status == Some(401));
            let diagnostic = diagnostic.filter(|_| !credential_request);
            let coding_diagnosed = diagnostic.and_then(OpenApiDiagnostic::response_reason)
                == Some(openbindings_openapi::ResponseReason::InvalidContentCoding);
            let mut facts = Exchange::response_facts();
            if let Some(diagnostic) = diagnostic
                && let Some(response) = diagnostic.response()
            {
                let proxy = exchange
                    .hops
                    .last()
                    .filter(|_| response.status() == 407)
                    .and_then(|hop| hop.proxy.clone());
                let invalid_body = error
                    .is_some_and(|e| e.code() == openbindings_openapi::CODE_RESPONSE)
                    && !coding_diagnosed
                    && facts
                        .unremoved_coding
                        .as_ref()
                        .is_some_and(|coding| coding.invalid_gzip);
                // The host can still explain the coding if the kind did not.
                // A failed selection must not print the body it was meant to
                // narrow. The reply may have failed to decode before lookup.
                // Keep ordinary unmapped status diagnostics and their masks.
                let restricted = error
                    .is_some_and(|e| e.code() == openbindings_openapi::CODE_RESPONSE)
                    && hints
                        .and_then(CallHints::binding)
                        .and_then(|binding| binding.value().get("data")?.get("output"))
                        .is_some_and(|output| {
                            output.get("pointer").is_some()
                                || output.get("body").and_then(|v| v.as_bool()) == Some(false)
                                // A member map applies only to a final 2xx.
                                // Without a body placement, only the named
                                // headers belong in the result.
                                || ((200..300).contains(&response.status())
                                    && output.get("receipt").is_none()
                                    && output.get("body").is_none())
                        });
                let (reason, failed) = (!invalid_body)
                    .then(|| response_message(diagnostic, response.status(), &mask))
                    .unzip();
                exchange.diagnosed = Exchange::masked_response(Response {
                    origin: response.origin(),
                    status: response.status(),
                    reason,
                    failed: failed.unwrap_or_default(),
                    retry_after: response.retry_after(),
                    content: match diagnostic.response_reason() {
                        _ if restricted => None,
                        Some(
                            ResponseReason::ExpressionFailed
                            | ResponseReason::ExpressionLimit
                            | ResponseReason::ExpressionDeclined,
                        ) => None,
                        _ => response.content(),
                    },
                    proxy,
                    credentials: Some("/credentials"),
                })
                .map(Box::new);
            }
            let unmapped = error.is_some_and(|e| e.code() == "openbindings.openapi.status");
            let mut explanation = exchange.explanation(error, unmapped, hints);
            if let Some(hop) = exchange.hops.first().filter(|hop| hop.dispatched) {
                let sent = || hop.credentials.iter().map(|c| c.scheme.as_str());
                let alike = Alike::logins(sent());
                let schemes: Vec<_> = sent()
                    .map(|name| marked_scheme(name, &alike, &mask))
                    .collect();
                let with = if schemes.is_empty() {
                    "without credentials".into()
                } else {
                    format!("with {}", crate::text::series(&schemes, "and"))
                };
                explanation.retry_note =
                    Some(format!("ob sent the request again {with} after HTTP 401"));
            }
            if completed_without_output && let Some(note) = facts.empty_note.take() {
                let sentence = exchange.status_line(note.sentence);
                let mut fields = Map::from_iter([
                    ("note".into(), sentence.clone().into()),
                    ("status".into(), note.status.into()),
                    ("statusDeclared".into(), note.declared.into()),
                    ("mediaType".into(), facts.media_type.take().into()),
                ]);
                let headers =
                    authentication_details(std::mem::take(&mut facts.authenticate), &mut fields);
                explanation.notes = vec![
                    std::iter::once(sentence)
                        .chain(headers)
                        .collect::<Vec<_>>()
                        .join(", "),
                ];
                explanation.success_note = Some(fields);
                explanation.hints.push("check the service response or update the description if an empty response is intended".into());
            }
            if completed_without_output
                && let Some(status) = facts.content
                && let Some(binding) = hints.and_then(CallHints::binding)
            {
                let had = format!("status {status} came with content");
                // A keepalive contributes bytes without supplying an item.
                let detail =
                    "A stream can contain no records even when the response includes bytes.";
                if let Some(fields) = explanation.left_out(binding, &had, detail) {
                    fields.insert("status".into(), status.into());
                }
            }
            if error.is_some() {
                transport_hint(&exchange, hints, &mut explanation);
            }
            if let Some(d) = diagnostic {
                describe(d, &exchange, hints, &mask, &mut explanation);
            } else if error.is_some() && !exchange.hops.is_empty() {
                explanation.diagnostic = Some(exchange_fields(&exchange));
            }
            if let Some(challenge) = error.and_then(|e| e.context_required()) {
                let reason = if credential_request {
                    let hop = &exchange.hops[0];
                    let anonymous = hop.credentials.is_empty();
                    let origin = anonymous.then(|| exchange.shown_origin(&hop.origin, &mask));
                    explain_unauthorized(&mut explanation, &exchange);
                    if let Some(origin) = origin {
                        (explanation.missing_login, explanation.open_choice) =
                            logins(&challenge, hints, true, &mask);
                        if let Some(context) = hints.and_then(CallHints::context)
                            && explicitly_anonymous(context)
                        {
                            explain_anonymous(&mut explanation, &origin);
                            explanation
                                .hints
                                .extend(credentialed_elections(&challenge, context, &mask));
                        }
                        "anonymous-unauthorized"
                    } else {
                        "rejected"
                    }
                } else {
                    let sent = !exchange.hops.is_empty();
                    (explanation.missing_login, explanation.open_choice) =
                        logins(&challenge, hints, sent, &mask);
                    challenge_reason(
                        &challenge,
                        hints.and_then(CallHints::context),
                        &mask,
                        &mut explanation,
                    )
                };
                undeclared_credential_schemes(&challenge, hints, &mask, &mut explanation);
                set_challenge_reason(&mut explanation, reason);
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
                explanation.details.extend_from_slice(&explanation.notes);
            }
            if !credential_request {
                explain_scope(
                    &mut explanation,
                    &exchange,
                    error.is_none(),
                    diagnostic,
                    &mask,
                );
                explain_negotiation(
                    &mut explanation,
                    &exchange,
                    facts,
                    error.is_none(),
                    coding_diagnosed,
                );
            }
            if error.is_some() {
                if exchange.hops.len() > 1 {
                    explain_redirected_anonymous(api, &mut explanation, &exchange, hints, &mask);
                    explain_redirected_401(&mut explanation, &exchange, hints, &mask);
                }
                explanation.details.extend(exchange.earlier_lines());
                if !credential_request {
                    explain_authentication(&mut explanation, &exchange);
                }
            }
            explanation
        }
        CallEnd::Challenge(challenge) => {
            let (missing_login, open_choice) = logins(challenge, hints, false, &mask);
            let mut explanation = Explanation {
                missing_login,
                open_choice,
                ..Explanation::default()
            };
            let reason = challenge_reason(
                challenge,
                hints.and_then(CallHints::context),
                &mask,
                &mut explanation,
            );
            undeclared_credential_schemes(challenge, hints, &mask, &mut explanation);
            set_challenge_reason(&mut explanation, reason);
            explanation
        }
        CallEnd::Preflight(request, control) => {
            let mut explanation = Explanation::default();
            if let Ok(Preflight::Refused(reason)) = api.preflight_details(request, control) {
                describe(
                    &reason.into(),
                    &Exchange::default(),
                    hints,
                    &mask,
                    &mut explanation,
                );
            }
            explanation
        }
    };
    if let Some((_, label)) = &mut explained.unoffered_choice
        && let Some(said) = said_choice(hints, &mask)
    {
        *label = said;
    }
    explained
}

/// `text` from `start` on, masked at the values its spans mark.
fn masked_reason(
    text: &str,
    start: usize,
    spans: Option<&[openbindings_openapi::MessageSpan]>,
    mask: &MessageMask,
    limit: usize,
) -> crate::kinds::Shown {
    use openbindings_openapi::MessageSpan;
    let ranges = spans.and_then(|spans| {
        let mut ranges = Vec::<Range<usize>>::new();
        let mut at = 0;
        for span in spans {
            match *span {
                MessageSpan::Fixed(words) if text.get(at..)?.starts_with(words) => {
                    at += words.len()
                }
                MessageSpan::Value { start, end }
                    if start == at && text.get(start..end).is_some() =>
                {
                    if let Some(previous) = ranges.last_mut().filter(|r| r.end == start) {
                        previous.end = end;
                    } else {
                        ranges.push(start..end);
                    }
                    at = end;
                }
                _ => return None,
            }
        }
        ranges.retain(|range| range.end > start);
        for range in &mut ranges {
            *range = range.start.saturating_sub(start)..range.end - start;
        }
        (at == text.len()).then_some(ranges)
    });
    mask.sentence(&text[start..], ranges.as_deref(), limit)
}

/// Why a response gave no value, and whether the reason began by saying that
/// its status made the call fail. ob says that itself, so the words are left
/// out. They are found before masking, which can hide digits of the status.
fn response_message(
    diagnostic: &OpenApiDiagnostic,
    status: u16,
    mask: &MessageMask,
) -> (crate::kinds::Shown, bool) {
    let text = diagnostic.to_string();
    let failed = format!("The server answered with status {status}, so the call did not succeed");
    if text.starts_with(&failed) {
        let spans = diagnostic.message_spans();
        let reason = masked_reason(&text, failed.len(), spans, mask, CONTENT_SHOWN);
        return (reason, true);
    }
    (diagnostic_message(diagnostic, mask, CONTENT_SHOWN), false)
}

fn diagnostic_message(
    diagnostic: &OpenApiDiagnostic,
    mask: &MessageMask,
    bound: usize,
) -> crate::kinds::Shown {
    // Read the ceiling from the typed client failure. The command supplies
    // one recovery hint separately from the reason.
    if diagnostic.limit() == Some("limits.redirects")
        && diagnostic.remedy().kind() == "implementationLimit"
        && diagnostic.remedy().target() == "limits.redirects"
        && diagnostic.response().is_some()
        && !diagnostic.redirect_not_sent()
        && let Some(DiagnosticReason::Limit {
            kind: LimitKind::Redirects,
            maximum,
            ..
        }) = diagnostic
            .source()
            .and_then(|error| error.downcast_ref::<Diagnostic>())
            .and_then(|cause| cause.reason())
    {
        let reason = format!(
            "The response would take more than {maximum} redirects (OA31-112). This is ob's limit."
        );
        return mask.sentence(&reason, Some(&[]), bound);
    }
    if diagnostic.limit() == Some("limits.body_bytes")
        && let Some(response) = diagnostic.response()
    {
        let message = body_limit(diagnostic, response.status());
        return mask.sentence(&message, Some(&[]), bound);
    }
    if diagnostic.limit() == Some("limits.nodes")
        && let Some(response) = diagnostic.response()
    {
        let maximum = crate::text::grouped(super::options().limits.nodes);
        let message = format!(
            "{} with status {} exceeds the limit of {maximum} JSON values (limits.nodes).",
            limited(diagnostic),
            response.status()
        );
        return mask.sentence(&message, Some(&[]), bound);
    }
    masked_reason(
        &diagnostic.to_string(),
        0,
        diagnostic.message_spans(),
        mask,
        bound,
    )
}

fn body_limit(diagnostic: &OpenApiDiagnostic, status: u16) -> String {
    let maximum = crate::text::grouped(super::options().limits.body_bytes);
    format!(
        "{} with status {status} exceeds ob's fixed body limit of {maximum} bytes (limits.body_bytes).",
        limited(diagnostic)
    )
}

/// What a response limit was reached by. Where a response is read one record or
/// event at a time, the limit holds for each, and the adapter's words say so.
fn limited(diagnostic: &OpenApiDiagnostic) -> &'static str {
    let item = diagnostic.message_spans().is_some_and(|spans| {
        spans.iter().any(|span| {
            matches!(span, openbindings_openapi::MessageSpan::Fixed(words)
                if words.contains("one record or event of the response"))
        })
    });
    if item {
        "One record or event of the response"
    } else {
        "The response"
    }
}

fn set_challenge_reason(explanation: &mut Explanation, reason: &'static str) {
    explanation.context_refused = matches!(reason, "security-not-offered" | "rejected");
    explanation
        .diagnostic
        .get_or_insert_with(Map::new)
        .insert("reason".into(), qualified(reason).into());
}

/// A single security alternative is the whole challenge schema.
fn branches(root: openbindings::JsonRef<'_>) -> impl Iterator<Item = openbindings::JsonRef<'_>> {
    let one_of = root.get("oneOf");
    one_of
        .and_then(openbindings::JsonRef::elements)
        .into_iter()
        .flatten()
        .chain(one_of.is_none().then_some(root))
}

fn offered_schemes(security: openbindings::JsonRef<'_>) -> impl Iterator<Item = Cow<'_, str>> {
    security
        .at("/items/enum")
        .and_then(JsonRef::elements)
        .into_iter()
        .flatten()
        .filter_map(JsonRef::as_str)
}

fn credentialed_elections(
    challenge: &ContextChallenge,
    context: &JsonValue,
    mask: &MessageMask,
) -> Option<String> {
    let schema = challenge.schema();
    let offered = offered_names(&schema);
    let alike = Alike::logins(offered.iter().map(|name| &**name));
    let alternatives: Vec<_> = branches(schema.value().view())
        .filter_map(|branch| {
            let security = branch.at("/properties/security")?;
            let origin = branch.at("/properties/credentials/required/0")?.as_str()?;
            let credentials = context.get("credentials")?.get(&origin)?;
            let names: Vec<_> = offered_schemes(security).collect();
            (!names.is_empty() && names.iter().all(|name| credentials.get(name).is_some()))
                .then(|| election_names(names.iter().map(|name| &**name), &alike, mask))
        })
        .collect();
    election_hint(alternatives.into_iter(), offered.iter().map(|name| &**name))
}

/// Every login name that a challenge offers, in its order.
fn offered_names(schema: &openbindings::JsonObject) -> Vec<Cow<'_, str>> {
    (branches(schema.value().view()))
        .filter_map(|branch| branch.at("/properties/security"))
        .flat_map(offered_schemes)
        .collect()
}

/// The name of a login in one list, with its mark.
fn marked_scheme(name: &str, alike: &Alike<&str>, mask: &MessageMask) -> String {
    super::said_scheme(name, mask) + alike.mark(name)
}

/// A login as the array that the context takes, for a person to read.
fn election_names<'n>(
    names: impl Iterator<Item = &'n str>,
    alike: &Alike<&str>,
    mask: &MessageMask,
) -> String {
    let names: Vec<_> = names
        .map(|name| super::quoted_scheme(name, alike, mask))
        .collect();
    format!("[{}]", names.join(","))
}

/// What to add to [election_names], where a person cannot copy one of `names`.
fn exact_names<'n>(mut names: impl Iterator<Item = &'n str>) -> &'static str {
    match names.any(|name| matches!(crate::text::login_name(name), Cow::Owned(_))) {
        true => {
            ". A login's name is a URI, shown here without its userinfo and the values of its query. The description has the exact name, and so has challenge.schema with -F json"
        }
        false => "",
    }
}

fn election_hint<'n>(
    alternatives: impl Iterator<Item = String>,
    names: impl Iterator<Item = &'n str>,
) -> Option<String> {
    let alternatives = alternatives.collect::<Vec<_>>().join(" or ");
    (!alternatives.is_empty()).then(|| {
        format!(
            "choose a login that this context has credentials for: set security to {alternatives}{}",
            exact_names(names)
        )
    })
}

fn undeclared_credential_schemes(
    challenge: &openbindings_context::ContextChallenge,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
    explanation: &mut Explanation,
) {
    let Some(hints) = hints else { return };
    let Some(credentials) = hints.context().and_then(|c| c.get("credentials")) else {
        return;
    };
    let schema = challenge.schema();
    let Some(origin) = branches(schema.value().view())
        .find_map(|b| b.at("/properties/credentials/required/0")?.as_str())
    else {
        return;
    };
    let Some(entry) = credentials.get(&origin).and_then(|e| e.members()) else {
        return;
    };
    let present: BTreeSet<_> = entry.filter_map(|member| member.name.as_str()).collect();
    // The challenge offers a subset of the declared alternatives. Only
    // look up the operation if the challenge alone cannot account for a name.
    if present.is_subset(&offered_names(&schema).into_iter().collect()) {
        return;
    }
    let Some(operation) = hints
        .binding()
        .and_then(super::description::bound_operation)
    else {
        return;
    };
    let mut declared = BTreeSet::new();
    // Those that the operation inherits are among them.
    let security = operation.inspect().security;
    if security.is_some_and(|it| super::collect_scheme_names(&it, &mut declared).is_none()) {
        return;
    }
    let undeclared: BTreeSet<_> = present
        .into_iter()
        .filter(|name| !declared.contains(&**name))
        .collect();
    if undeclared.is_empty() {
        return;
    }
    let alike = Alike::logins(undeclared.iter().map(|name| &**name));
    let shown = undeclared
        .iter()
        .take(3)
        .map(|exact| {
            let name = super::said_scheme(exact, mask);
            let name = match name.char_indices().nth(64) {
                Some((end, _)) => format!("{}...", &name[..end]),
                None => name,
            };
            crate::text::quoted(&name) + alike.mark(exact)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = undeclared
        .len()
        .checked_sub(3)
        .filter(|n| *n != 0)
        .map(|n| format!(" and {n} more"))
        .unwrap_or_default();
    // Explicit context and later answers can also supply these names.
    // Use only the names in context already loaded for this call.
    let saved = hints
        .stored_context()
        .and_then(|ctx| {
            ctx.value()
                .value()
                .get("credentials")?
                .get(&origin)?
                .members()
        })
        .is_some_and(|entry| {
            let names = entry
                .filter_map(|member| member.name.as_str())
                .collect::<BTreeSet<_>>();
            undeclared.is_subset(&names)
        });
    let label = if saved {
        "stored credential scheme names"
    } else {
        "credential scheme names in context"
    };
    explanation.context_note = Some(format!(
        "{label} for this origin that this operation does not declare: {shown}{more}"
    ));
    // Declared names come from the description. A name in context can
    // itself be sensitive, so keep the same protection as for display.
    let declared: BTreeSet<_> = declared.iter().map(|name| mask.words(name)).collect();
    let undeclared: Vec<_> = (undeclared.iter())
        .map(|name| super::said_scheme(name, mask))
        .collect();
    explanation.diagnostic.get_or_insert_with(Map::new).insert(
        "credentialSchemes".into(),
        json!({"undeclared":undeclared,"declared":declared}),
    );
}

pub(super) fn protect_security(
    challenge: &ContextChallenge,
    choice: &JsonValue,
    rejected: Option<&Rejected>,
) -> Option<ProtectedChoice> {
    let elected = elected(choice)?;
    let reask = match rejected {
        None if elected.is_empty() => Some(challenge.clone()),
        Some(Rejected { carried, held, .. })
            if carried.iter().any(|name| elected.contains(name.as_str())) =>
        {
            reask_security(challenge, &elected, held)
        }
        _ => return None,
    };
    let schema = challenge.schema();
    let offered: Vec<_> = (offered_names(&schema).into_iter())
        .chain(elected)
        .map(Cow::into_owned)
        .collect();
    let with = Box::new(move |choice: &JsonValue| with(choice, &offered));
    Some(ProtectedChoice { reask, with })
}

/// The scheme names of the security alternative `context` elects.
fn elected(context: &JsonValue) -> Option<BTreeSet<Cow<'_, str>>> {
    let names = context.get("security")?.elements()?;
    names.map(JsonRef::as_str).collect()
}

/// The login that the context chooses, in words that show no credential.
fn said_choice(hints: Option<&dyn CallHints>, mask: &MessageMask) -> Option<String> {
    let hints = hints?;
    let choice = elected(hints.context()?)?;
    if choice.is_empty() {
        return Some("no credentials".into());
    }
    // A name the description does not declare can be a credential stored in the
    // wrong place, so it is not shown.
    let source = hints.binding()?.source().data()?;
    let names = || choice.iter().map(|name| &**name);
    Some(
        match super::DeclaredLogins::of(Some(source.view())).include_all(&choice) {
            true => election_names(names(), &Alike::logins(names()), mask),
            false => "it names a login the API description does not declare".into(),
        },
    )
}
/// That the operation has no such login as the context chooses, where that is so.
fn unknown_choice(
    operation: &Operation,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
) -> Option<String> {
    let choice = elected(hints?.context()?)?;
    let known = super::description::logins_of(operation)?;
    let is_choice = |login: &BTreeSet<String>| {
        login.len() == choice.len() && login.iter().all(|name| choice.contains(name.as_str()))
    };
    if known.iter().any(is_choice) {
        return None;
    }
    if choice.is_empty() {
        return Some("the context chooses no login, and this operation needs one".into());
    }
    let said = said_choice(hints, mask)?;
    Some(format!(
        "the context chooses a login that this operation does not have: {said}"
    ))
}

/// The logins that each could fill a required parameter which the binding, whose
/// data is `data`, gives no value, where there are several and a call uses one.
fn filling_logins(
    operation: &Operation,
    data: Option<JsonRef<'_>>,
    mask: &MessageMask,
) -> Option<String> {
    let awaited = super::keys::awaited(operation, data);
    let logins = super::description::logins_of(operation)?;
    let alike = Alike::logins(logins.iter().flatten().map(String::as_str));
    let said = |login: &BTreeSet<String>| {
        let names: Vec<_> = (login.iter())
            .map(|name| marked_scheme(name, &alike, mask))
            .collect();
        match &names[..] {
            [first, more @ ..] if !more.is_empty() => {
                format!("{first} together with {}", crate::text::series(more, "and"))
            }
            _ => names.concat(),
        }
    };
    let offers = "the API description offers several logins, and a call uses only one of them";
    let fills = |login: &&BTreeSet<_>| (awaited.iter().flatten()).any(|name| login.contains(name));
    let all: Vec<_> = logins.iter().filter(fills).map(said).collect();
    match &all[..] {
        [] | [_] => None,
        [rest @ .., last] if all.len() <= 10 => {
            Some(format!("{offers}: {}, or {last}", rest.join(", ")))
        }
        _ => Some(offers.into()),
    }
}

/// How a call carries the security alternative `context` elects, of the logins
/// `offered`.
fn with(context: &JsonValue, offered: &[String]) -> String {
    match elected(context) {
        Some(names) if !names.is_empty() => {
            let alike = Alike::logins(offered.iter().map(String::as_str));
            let shown = |name: &Cow<'_, str>| {
                format!("{}{}", crate::text::login_name(name), alike.mark(name))
            };
            format!("with {}", super::names(&names.iter().map(shown).collect()))
        }
        _ => "without credentials".into(),
    }
}

/// Re-ask only when the challenge offers the elected set and ob can set
/// aside each credential that it is about to ask for.
fn reask_security(
    challenge: &ContextChallenge,
    elected: &BTreeSet<Cow<'_, str>>,
    held: &[String],
) -> Option<ContextChallenge> {
    if elected.len() != held.len() {
        return None;
    }
    let schema = challenge.schema();
    let root = schema.value().view();
    let branch = branches(root).find(|branch| {
        branch
            .at("/properties/security")
            .is_some_and(|security| offered_schemes(security).collect::<BTreeSet<_>>() == *elected)
    })?;
    let origin = branch.at("/properties/credentials/required/0")?.as_str()?;
    if elected
        .iter()
        .any(|name| !held.contains(&super::credential_path(&origin, name)))
    {
        return None;
    }
    if root.get("oneOf").is_none() {
        return Some(challenge.clone());
    }
    let only = JsonValue::parse(format!("[{}]", branch.text())).ok()?;
    let revised = Document::from_json(challenge.value().value().clone())
        .set("/schema/oneOf", &only)
        .ok()?;
    ContextChallenge::from_json(revised.value().clone().as_object().ok()?).ok()
}

/// Ask the adapter what this operation needs without a stored, unoffered
/// choice. It does not know the input then. Where that changes what it asks for,
/// such as a login for a parameter that the input gives, `challenge` stands, which
/// knew it. Where it then needs nothing, the call goes on without a login if one
/// is not needed and nothing is stored for another. It then says so itself, so
/// that the adapter elects none. Another login that a credential is there for
/// is none that a person chose, so the challenge stays.
pub(super) fn stored_challenge<T>(
    api: &OpenApi<T>,
    binding: &openbindings::Binding,
    challenge: &openbindings_context::ContextChallenge,
    stored: &openbindings_context::Context,
    control: &openbindings_invocation::CancellationToken,
) -> Option<(
    Option<openbindings_context::ContextChallenge>,
    openbindings_context::Context,
)> {
    let value = stored.value().value();
    value.get("security")?;
    let mask = MessageMask::for_call(value.get("credentials"));
    let reason = |ch, ctx| challenge_reason(ch, Some(ctx), &mask, &mut Explanation::default());
    if reason(challenge, value) != "security-not-offered" {
        return None;
    }
    let reduced = openbindings::Document::from_json(value.clone())
        .remove("/security")
        .ok()?;
    let context = openbindings_context::Context::try_from(reduced.value().clone()).ok()?;
    let mut request =
        openbindings_invocation::BindingRequest::new(binding.document().clone(), binding.key());
    request.context = Some(context.clone());
    match api.preflight_details(&request, control).ok()? {
        Preflight::Challenge(ch) => {
            let same = ch.schema().value().semantic_eq(challenge.schema().value());
            Some((
                Some(if same == Some(true) {
                    ch
                } else {
                    challenge.clone()
                }),
                context,
            ))
        }
        Preflight::Ready => {
            let offered = super::description::bound_operation(binding)
                .and_then(|operation| super::description::logins_of(&operation));
            if !offered.is_some_and(|it| super::description::without_login(value.view(), &it)) {
                return Some((Some(challenge.clone()), context));
            }
            let none = JsonValue::parse("[]").ok()?;
            let none = Document::from_json(context.value().value().clone())
                .set("/security", &none)
                .ok()?;
            let none = none.value().clone();
            Some((None, openbindings_context::Context::try_from(none).ok()?))
        }
        _ => None,
    }
}

/// Stored credential entries outside the challenge. Name only origins and scheme names.
pub(super) fn stored_entries(
    ch: &openbindings_context::ContextChallenge,
    stored: &openbindings::JsonValue,
) -> Vec<String> {
    use openbindings::JsonRef;
    let schema = ch.schema();
    let required: Vec<_> = branches(schema.value().view())
        .filter_map(|b| b.at("/properties/credentials/properties"))
        .collect();
    if required.is_empty() {
        return Vec::new();
    }
    let credentials = stored.get("credentials");
    let mask = MessageMask::for_call(credentials);
    let mut entries = Vec::new();
    let origins = credentials.and_then(JsonRef::members).into_iter().flatten();
    let stored: BTreeSet<_> = (origins
        .filter_map(|origin| origin.value.members())
        .flatten())
    .filter_map(|scheme| scheme.name.as_str())
    .collect();
    let alike = Alike::logins(stored.iter().map(|name| &**name));
    for origin in credentials.and_then(JsonRef::members).into_iter().flatten() {
        let Some(key) = origin.name.as_str() else {
            continue;
        };
        for scheme in origin.value.members().into_iter().flatten() {
            let Some(name) = scheme.name.as_str() else {
                continue;
            };
            if !required.iter().any(|map| {
                map.get(&key)
                    .and_then(|s| s.get("properties")?.get(&name))
                    .is_some()
            }) {
                let origin = mask.words(&crate::text::public_url(&key));
                let name = super::quoted_scheme(&name, &alike, &mask);
                entries.push(format!("{name} for {}", crate::text::quoted(&origin)));
            }
        }
    }
    entries.sort();
    entries
}

/// A login that a challenge offers, by the names of its schemes.
struct Offered<'a> {
    names: BTreeSet<Cow<'a, str>>,
    /// What it still needs, by the schema: a credential for one of the schemes in
    /// each group. A value in the input can stand for one, and then none is needed.
    lacks: Vec<Vec<String>>,
    /// Whether the context has a credential for one of its schemes.
    held: bool,
}
impl<'a> Offered<'a> {
    fn of(branch: JsonRef<'a>, credentials: Option<JsonRef<'_>>) -> Option<Self> {
        let names: BTreeSet<_> = offered_schemes(branch.at("/properties/security")?).collect();
        let origin = branch
            .at("/properties/credentials/required/0")
            .and_then(JsonRef::as_str);
        let entry = (origin.as_ref()).and_then(|origin| credentials?.get(origin));
        let is_held = |name: &str| entry.is_some_and(|entry| entry.get(name).is_some());
        let needs = (origin.as_ref())
            .and_then(|origin| branch.at("/properties/credentials/properties")?.get(origin));
        let mut lacks = needs.map(needed).unwrap_or_default();
        lacks.retain(|group| !group.iter().any(|name| is_held(name)));
        Some(Self {
            held: names.iter().any(|name| is_held(name)),
            names,
            lacks,
        })
    }
    /// Its names and what it lacks, and never a value.
    fn said(&self, alike: &Alike<&str>, mask: &MessageMask) -> String {
        let shown = |names: Vec<&str>, word| {
            let names: Vec<_> = (names.into_iter())
                .map(|name| marked_scheme(name, alike, mask))
                .collect();
            crate::text::series(&names, word)
        };
        let lacks = |name: &str| self.lacks.iter().flatten().any(|lacked| lacked == name);
        let of = || {
            let each = |group: &Vec<_>| shown(group.iter().map(String::as_str).collect(), "or");
            crate::text::series(&self.lacks.iter().map(each).collect::<Vec<_>>(), "and")
        };
        let state = match (self.lacks.is_empty(), self.names.is_empty()) {
            (true, true) => return "no login".into(),
            (true, false) if self.held => "has a credential".into(),
            (true, false) => "needs no credential".into(),
            (false, false) if self.names.iter().all(|name| lacks(name)) => "no credential".into(),
            (false, _) => format!("no credential for {}", of()),
        };
        let names = match self.names.is_empty() {
            true => "no login".into(),
            false => shown(self.names.iter().map(|name| &**name).collect(), "and"),
        };
        format!("{names} ({state})")
    }
}
/// The credentials that a schema of one origin requires. Of a group, any one does.
fn needed(schema: JsonRef<'_>) -> Vec<Vec<String>> {
    fn required<'a>(of: JsonRef<'a>) -> impl Iterator<Item = String> + 'a {
        let names = of.get("required").and_then(JsonRef::elements);
        (names.into_iter().flatten()).filter_map(|name| Some(name.as_str()?.into_owned()))
    }
    let shared = schema.get("allOf").and_then(JsonRef::elements);
    let shared = (shared.into_iter().flatten())
        .filter_map(|one| one.get("anyOf")?.elements())
        .map(|each| each.flat_map(required).collect());
    required(schema)
        .map(|name| vec![name])
        .chain(shared)
        .collect()
}

/// Whether the operation has a login that is not `offered` only because the input
/// leaves a parameter without a value that a credential of the others fills. The
/// one that is offered is then no more chosen than any other.
fn leaves_out(binding: &openbindings::Binding, offered: &[Offered<'_>]) -> bool {
    if super::description::listed_logins(binding).is_some_and(|listed| listed <= offered.len()) {
        return false;
    }
    let Some(operation) = super::description::bound_operation(binding) else {
        return false;
    };
    let data = binding.data();
    let awaited = super::keys::awaited(&operation, data.as_ref().map(|data| data.view()));
    let is_offered = |login: &BTreeSet<String>| {
        (offered.iter()).any(|one| {
            one.names.len() == login.len() && one.names.iter().all(|name| login.contains(&**name))
        })
    };
    let lacks_value = |login: &BTreeSet<String>| {
        (awaited.iter()).any(|names| !names.iter().any(|name| login.contains(name)))
    };
    super::description::logins_of(&operation)
        .is_some_and(|all| all.iter().any(|it| lacks_value(it) && !is_offered(it)))
}

/// In words, the login that a call lacks a credential for, where it is the chosen
/// or the only one, or else each login that the call can take, in the order of the
/// description, and which of them the context has credentials for: never a value.
/// None of several is said to be the better one.
fn logins(
    challenge: &ContextChallenge,
    hints: Option<&dyn CallHints>,
    sent: bool,
    mask: &MessageMask,
) -> (Option<String>, Vec<String>) {
    let context = hints.and_then(CallHints::context);
    let operation = (hints.and_then(CallHints::binding))
        .map(|binding| format!(" for operation {}", mask.words(&binding.operation_key())))
        .unwrap_or_default();
    let schema = challenge.schema();
    let credentials = context.and_then(|c| c.get("credentials"));
    let mut offered: Vec<_> = branches(schema.value().view())
        .filter_map(|branch| Offered::of(branch, credentials))
        .collect();
    let all = offered_names(&schema);
    let alike = Alike::logins(all.iter().map(|name| &**name));
    // A service that refused the call without a login refused that choice.
    let chosen = context
        .filter(|c| c.get("security").is_some())
        .filter(|c| !(sent && explicitly_anonymous(c)));
    if let Some(context) = chosen {
        let chosen = elected(context);
        offered.retain(|login| Some(&login.names) == chosen.as_ref());
    }
    let held = (offered.iter()).any(|login| login.held && login.lacks.is_empty());
    let binding = hints.and_then(CallHints::binding);
    let is_open = chosen.is_none() && binding.is_some_and(|binding| leaves_out(binding, &offered));
    if let [login] = &offered[..]
        && !login.lacks.is_empty()
        && !is_open
    {
        let said = login.said(&alike, mask);
        return (Some(format!("missing login{operation}: {said}")), vec![]);
    }
    // The only login offered is open too where its credential is held and
    // the kind still asked before any request.
    if chosen.is_some() || offered.is_empty() || offered.len() < 2 && !is_open && (sent || !held) {
        return (None, vec![]);
    }
    let each: Vec<_> = (offered.iter())
        .map(|login| login.said(&alike, mask))
        .collect();
    let mut lines = vec![format!("possible logins{operation}: {}", each.join(", "))];
    if held && !sent {
        lines.push(
            "the call was not sent, because having a credential does not choose the login".into(),
        );
    }
    (None, lines)
}

/// What a person can choose in place of a login that is not offered, as the
/// context has it. Empty where the challenge asks for something else.
fn usable_logins(challenge: &ContextChallenge, mask: &MessageMask) -> Vec<String> {
    let schema = challenge.schema();
    let all = offered_names(&schema);
    let alike = Alike::logins(all.iter().map(|name| &**name));
    let logins: Vec<_> = branches(schema.value().view())
        .filter_map(|branch| {
            let names: BTreeSet<_> = offered_schemes(branch.at("/properties/security")?).collect();
            let none = if names.is_empty() { " (no login)" } else { "" };
            let names = election_names(names.iter().map(|name| &**name), &alike, mask);
            Some(format!("{{\"security\":{names}}}{none}"))
        })
        .collect();
    let said = || {
        let logins = crate::text::series(&logins, "or");
        let exact = exact_names(all.iter().map(|name| &**name));
        format!("this call can take {logins}{exact}")
    };
    (!logins.is_empty()).then(said).into_iter().collect()
}

/// The pinned adapter offers either a server or usable security sets. Its
/// credential schemas key the required schemes by the elected origin.
fn challenge_reason(
    challenge: &openbindings_context::ContextChallenge,
    context: Option<&openbindings::JsonValue>,
    mask: &MessageMask,
    explanation: &mut Explanation,
) -> &'static str {
    use openbindings::JsonRef;
    use std::collections::BTreeSet;
    let schema = challenge.schema();
    let root = schema.value().view();
    if let Some(server) = root.get("properties").and_then(|p| p.get("server"))
        && server.get("const").is_none()
    {
        return if server
            .get("properties")
            .and_then(|p| p.get("baseUrl"))
            .is_some()
        {
            "server-base-url"
        } else {
            "server-choice"
        };
    }
    let Some(context) = context else {
        return "missing";
    };
    let selected = context
        .get("security")
        .and_then(JsonRef::elements)
        .map(|names| names.filter_map(JsonRef::as_str).collect::<BTreeSet<_>>());
    let credentials = context.get("credentials");
    let mut offered = 0;
    let mut satisfied = 0;
    let mut missing_schemes = BTreeSet::new();
    for branch in branches(root) {
        let Some(props) = branch.get("properties") else {
            continue;
        };
        let Some(security) = props.get("security") else {
            continue;
        };
        let names: BTreeSet<_> = offered_schemes(security).collect();
        if selected.as_ref().is_some_and(|choice| choice != &names) {
            continue;
        }
        offered += 1;
        let Some(origin) = props
            .get("credentials")
            .and_then(|c| c.get("required"))
            .and_then(|r| r.element(0))
            .and_then(JsonRef::as_str)
        else {
            continue;
        };
        let entry = credentials.and_then(|c| c.get(&origin));
        let mut missing = names
            .into_iter()
            .filter(|name| entry.and_then(|e| e.get(name)).is_none())
            .peekable();
        if missing.peek().is_none() {
            satisfied += 1;
        } else {
            missing_schemes.extend(missing.map(|name| (origin.clone(), name)));
        }
    }
    if selected.is_some() && offered == 0 {
        explanation.unoffered_choice = Some(("security", "its login names are not shown".into()));
        explanation.open_choice = usable_logins(challenge, mask);
        "security-not-offered"
    } else if satisfied > 0 && (offered > 1 || selected.is_none()) {
        // Credentials for a login do not choose it.
        "security-choice"
    } else {
        let mut lines = Vec::new();
        let mut origins = Vec::new();
        let all = offered_names(&schema);
        let alike = Alike::logins(all.iter().map(|name| &**name));
        for (needed, scheme) in &missing_schemes {
            let given: BTreeSet<_> = credentials
                .and_then(JsonRef::members)
                .into_iter()
                .flatten()
                .filter(|entry| entry.value.get(scheme).is_some())
                .filter_map(|entry| entry.name.as_str())
                .filter(|key| {
                    key != needed
                        && url::Url::parse(key).is_ok_and(|u| {
                            u.origin().is_tuple() && u.origin().ascii_serialization() == *key
                        })
                })
                .map(|key| mask.words(&key))
                .collect();
            if !given.is_empty() {
                let needed = mask.words(needed);
                let shown = marked_scheme(scheme, &alike, mask);
                // A program looks this one up in the context, so it is exact.
                let scheme = mask.words(scheme);
                lines.push(format!(
                    "credentials for {shown} are given for {}. This request needs {needed}",
                    given.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
                origins.push(json!({"scheme":scheme, "givenFor":given, "neededFor":needed}));
            }
        }
        if lines.is_empty() {
            return "missing";
        }
        explanation.text_details.push(format!(
            "{}, and credentials apply to one origin",
            lines.join(". ")
        ));
        explanation
            .diagnostic
            .get_or_insert_with(Map::new)
            .insert("credentialOrigins".into(), origins.into());
        "credential-origin"
    }
}

impl Hop {
    /// The companion's fixed failure labels. Other host details can contain echoed values.
    pub(in crate::kinds) fn failure_reason(&self) -> Option<&'static str> {
        match self.failure.as_deref() {
            Some("request dispatch failed") => Some("request-dispatch-failed"),
            Some("connection closed before a response was received") => Some("connection-closed"),
            Some("DNS resolution failed") => Some("dns-resolution"),
            Some("connection refused") => Some("connection-refused"),
            Some("TLS establishment failed") => Some("tls-establishment"),
            Some(CONNECT_FAILED) => Some("connection-or-tls"),
            Some("request deadline exceeded") => Some("request-deadline"),
            Some("response body deadline exceeded") => Some("response-body-deadline"),
            Some("the connection closed before the whole body arrived") => {
                Some("response-body-incomplete")
            }
            Some("response body delivery failed") => Some("response-body-delivery"),
            // Only a response observed with a prefix ends with these.
            Some("invalid or incomplete gzip response") => Some("response-body-coding"),
            Some(OBSERVATION_STOPPED) => Some("response-observation-stopped"),
            _ => None,
        }
    }
}

fn transport_hint(
    exchange: &Exchange,
    hints: Option<&dyn CallHints>,
    explanation: &mut Explanation,
) {
    explanation.connection_lost_before_response = exchange.hops.last().is_some_and(|hop| {
        hop.status.is_none() && hop.failure_reason() == Some("connection-closed")
    });
    let hint = match exchange.hops.last().and_then(|hop| hop.failure.as_deref()) {
        Some("request dispatch failed" | "connection closed before a response was received") => {
            Some(format!(
                "no usable response arrived. {}",
                Exchange::response_facts().repeat_hint
            ))
        }
        Some("the connection closed before the whole body arrived") => Some(format!(
            "the status arrived, but the connection closed before the whole body arrived. {}",
            Exchange::response_facts().repeat_hint
        )),
        Some("response body delivery failed") => Some(format!(
            "the status arrived and reading the content failed. {}",
            Exchange::response_facts().repeat_hint
        )),
        Some("invalid or incomplete gzip response") => Some(format!(
            "the status arrived, but its gzip content was invalid or incomplete; any output shown came before that point. {}",
            Exchange::response_facts().repeat_hint
        )),
        Some("connection refused")
            if exchange.hops.len() == 1 && exchange.hops[0].proxy.is_none() =>
        {
            hints.and_then(CallHints::supplied_destination)
        }
        _ => None,
    };
    explanation.hints.extend(hint);
}

fn explain_unauthorized(explanation: &mut Explanation, exchange: &Exchange) {
    explanation.request_rejected = true;
    // A credential request must not display text chosen by the service.
    // Keep the request route and status, even when the response was masked.
    explanation.diagnostic = Some(exchange_fields(exchange));
    if explanation.rejected.is_none() {
        explanation.details.splice(0..0, exchange.said());
    }
}

fn explain_negotiation(
    explanation: &mut Explanation,
    exchange: &Exchange,
    facts: super::ResponseFacts,
    success: bool,
    coding_diagnosed: bool,
) {
    if let Some((accept, encoding)) = facts.sent_accept {
        let line = super::negotiation::sent_accept(Some(&accept), Some(&encoding));
        let fields = if success {
            // A binding can map a 406 through its failure member.
            explanation.notes.push(line);
            &mut explanation.success_note
        } else {
            explanation.details.push(line);
            &mut explanation.diagnostic
        }
        .get_or_insert_with(|| exchange_fields(exchange));
        fields.insert("sentAccept".into(), accept.into());
        fields.insert("sentAcceptEncoding".into(), encoding.into());
    }
    if !success && let Some(encoding) = facts.unremoved_coding {
        let fields = explanation
            .diagnostic
            .get_or_insert_with(|| exchange_fields(exchange));
        if encoding.invalid_gzip {
            fields.insert("invalidGzip".into(), true.into());
            let hint = if coding_diagnosed {
                facts.repeat_hint.to_owned()
            } else {
                format!(
                    "the status arrived and the content does not decode as its Content-Encoding says. {} If it fails again, the service must correct it.",
                    facts.repeat_hint
                )
            };
            explanation.hints.push(hint);
            let coding = format!("response Content-Encoding: {}", encoding.field);
            let cause = "invalid gzip response body";
            if coding_diagnosed {
                explanation.details.push(coding);
            } else if let Some(message) = (explanation.outcome.as_mut())
                .map(|end| &mut end.why)
                .or(explanation.words.as_mut())
            {
                message.push_str(": ");
                message.push_str(cause);
                explanation.details.push(coding);
            } else {
                explanation.details.push(format!("{cause}. {coding}"));
            }
        } else {
            explanation
                .details
                .push(super::negotiation::unremoved(&encoding.field));
        }
        fields.insert("contentEncoding".into(), encoding.field.into());
    }
}

fn explicitly_anonymous(context: &JsonValue) -> bool {
    context
        .get("security")
        .and_then(JsonRef::elements)
        .is_some_and(|names| names.len() == 0)
}

fn explain_anonymous(explanation: &mut Explanation, origin: &str) {
    explanation.anonymous_rejected = true;
    explanation.details.push(format!(
        "the service at {origin} refused the anonymous request with status 401"
    ));
}

fn explain_redirected_anonymous<T: Transport>(
    api: &OpenApi<T>,
    explanation: &mut Explanation,
    exchange: &Exchange,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
) {
    let Some(last) = exchange.hops.last().filter(|hop| hop.status == Some(401)) else {
        return;
    };
    let Some(context) = hints
        .and_then(CallHints::context)
        .filter(|c| explicitly_anonymous(c))
    else {
        return;
    };
    explain_anonymous(explanation, &exchange.shown_origin(&last.origin, mask));
    set_challenge_reason(explanation, "anonymous-unauthorized");
    if let Some(binding) = hints.and_then(CallHints::binding)
        && let Some(election) = redirected_elections(api, binding, context, &last.origin, mask)
    {
        // Credentials do not follow a redirect to another origin, so an
        // election there needs a binding that calls it directly.
        let direct = exchange
            .hops
            .iter()
            .any(|hop| hop.origin != last.origin)
            .then(|| final_address(exchange, mask))
            .flatten();
        explanation.hints.push(match direct {
            Some(address) => format!("bind directly to {address} and {election}"),
            None => election,
        });
    }
}

/// The address of the final request, for a binding that calls it directly.
fn final_address(exchange: &Exchange, mask: &MessageMask) -> Option<String> {
    let origin = exchange.shown_origin(&exchange.hops.last()?.origin, mask);
    let request = exchange.request.as_ref()?;
    let (line, omitted) = match &request.without_query {
        Some(line) => (line, " (query omitted)"),
        None => (&request.full, ""),
    };
    let path = line.split_once(' ').map_or("", |(_, path)| path);
    Some(format!("{origin}{path}{omitted}"))
}

/// The adapter only challenges a 401 on the initial request. Check each
/// election the context covers with the same preflight rules at the final
/// origin, without starting another invocation.
fn redirected_elections<T: Transport>(
    api: &OpenApi<T>,
    binding: &openbindings::Binding,
    context: &JsonValue,
    origin: &str,
    mask: &MessageMask,
) -> Option<String> {
    let credentials = context.get("credentials")?.get(origin)?;
    let operation = super::description::bound_operation(binding)?;
    let mut alternatives = BTreeSet::new();
    for alternative in operation.inspect().security?.elements()? {
        let names = alternative.members()?.map(|(name, _)| name.to_owned());
        let names: BTreeSet<_> = names.collect();
        if names.is_empty() || names.iter().any(|name| credentials.get(name).is_none()) {
            continue;
        }
        let quote = |s: &str| serde_json::to_string(s).expect("strings serialize");
        let key = quote(origin);
        let security = serde_json::to_string(&names).expect("scheme names serialize");
        let value = JsonValue::parse(format!(
            r#"{{"server":{{"baseUrl":{key}}},"security":{security},"credentials":{{{key}:{}}}}}"#,
            credentials.text(),
        ))
        .ok()?;
        let mut request =
            openbindings_invocation::BindingRequest::new(binding.document().clone(), binding.key());
        request.context = Some(openbindings_context::Context::try_from(value).ok()?);
        let control = openbindings_kind_description::CancellationToken::new();
        if matches!(
            api.preflight_details(&request, &control),
            Ok(Preflight::Ready)
        ) {
            alternatives.insert(names);
        }
    }
    let all = || alternatives.iter().flatten().map(String::as_str);
    let alike = Alike::logins(all());
    let said =
        |names: &BTreeSet<String>| election_names(names.iter().map(String::as_str), &alike, mask);
    election_hint(alternatives.iter().map(said), all())
}

fn explain_redirected_401(
    explanation: &mut Explanation,
    exchange: &Exchange,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
) {
    let [first, .., last] = exchange.hops.as_slice() else {
        return;
    };
    if last.status != Some(401) || first.credentials.is_empty() {
        return;
    }
    let sent = !last.credentials.is_empty();
    let lost: Vec<_> = exchange.hops.windows(2).enumerate().filter_map(|(index, pair)| {
        let [from, to] = pair else { unreachable!() };
        if from.credentials.iter().all(|c| to.credentials.contains(c)) {
            return None;
        }
        let origin = exchange.shown_origin(&from.origin, mask);
        let destination = exchange.shown_origin(&to.origin, mask);
        let request = index + 2;
        Some(if from.origin == to.origin {
            format!("The redirect from {origin} to {destination} dropped the query credential at request {request} (OA31-115)")
        } else {
            format!("The redirect from {origin} to {destination} crossed origins at request {request} (OA31-115)")
        })
    }).collect();
    if lost.is_empty() {
        return;
    }
    let origin = exchange.shown_origin(&last.origin, mask);
    let (Some(request), Some(address)) = (&exchange.request, final_address(exchange, mask)) else {
        return;
    };
    let what = if sent {
        "no query credential"
    } else {
        "no credential"
    };
    explanation.details.push(format!(
        "{what} was sent on the final request to {origin}{} (request {}). {}",
        request.line().split_once(' ').map_or("", |(_, path)| path),
        exchange.hops.len(),
        lost.join(". ")
    ));
    let supplied = hints
        .and_then(CallHints::context)
        .and_then(|context| context.get("credentials")?.get(&last.origin)?.members())
        .is_some_and(|mut members| members.next().is_some());
    let credential_step = if supplied {
        ""
    } else {
        " and supply credentials for its origin"
    };
    let query_step = if exchange.hops.iter().all(|hop| hop.origin == first.origin) {
        " or ask the service to avoid the redirect when it requires a query credential"
    } else {
        ""
    };
    explanation.hints.push(format!(
        "bind directly to {address}{credential_step}{query_step}"
    ));
    let fields = explanation
        .diagnostic
        .get_or_insert_with(|| exchange_fields(exchange));
    fields.insert("credentialSent".into(), sent.into());
}

fn explain_authentication(explanation: &mut Explanation, exchange: &Exchange) {
    let values = Exchange::response_facts().authenticate;
    if !values.is_empty() {
        let fields = explanation
            .diagnostic
            .get_or_insert_with(|| exchange_fields(exchange));
        explanation
            .details
            .extend(authentication_details(values, fields));
    }
}

fn authentication_details(
    values: Vec<String>,
    fields: &mut Map<String, serde_json::Value>,
) -> Vec<String> {
    if values.is_empty() {
        return Vec::new();
    }
    let lines = values
        .iter()
        .map(|value| format!("WWW-Authenticate: {value}"))
        .collect();
    fields.insert("wwwAuthenticate".into(), values.into());
    lines
}

fn explain_scope(
    explanation: &mut Explanation,
    exchange: &Exchange,
    success: bool,
    diagnostic: Option<&OpenApiDiagnostic>,
    mask: &MessageMask,
) {
    let Some(scopes) = Exchange::response_facts().insufficient_scope else {
        return;
    };
    let names: Vec<_> = (scopes.iter())
        .map(|scope| crate::text::quoted(&mask.words(scope)))
        .collect();
    let declared = (!names.is_empty()).then(|| format!("declared scopes: {}", names.join(", ")));
    let scope_remedy = diagnostic.is_some_and(|d| {
        d.remedy().kind() == "context" && d.response().is_some_and(|r| r.status() == 403)
    });
    let credential_sent = exchange
        .hops
        .last()
        .is_some_and(|hop| !hop.credentials.is_empty());
    let line = || match &declared {
        Some(scopes) => {
            format!("the server reported insufficient_scope for the bearer token ({scopes})")
        }
        None => "the server reported insufficient_scope for the bearer token".to_owned(),
    };
    if success {
        match explanation.notes.first_mut() {
            Some(note) => *note = format!("{} ({note})", line()),
            None => explanation.notes.push(line()),
        }
    } else {
        if scope_remedy {
            explanation.details.extend(declared);
            explanation.hints.push("--context @FILE supplies context for one call. ob context set stores it for later calls".into());
        } else if credential_sent {
            explanation.details.push(line());
            if diagnostic.is_none() && explanation.hints.is_empty() && !explanation.request_rejected
            {
                explanation.hints.push("supply a credential with the required scopes using --context @FILE or replace the stored credential with ob context set".into());
            }
        }
        let fields = explanation
            .diagnostic
            .get_or_insert_with(|| exchange_fields(exchange));
        fields.insert("bearerError".into(), "insufficient_scope".into());
        fields.insert("scopes".into(), scopes.into());
    }
}

fn exchange_fields(exchange: &Exchange) -> Map<String, serde_json::Value> {
    route_diagnostic(exchange, &MessageMask::for_call(None), None)
}

fn route_diagnostic(
    exchange: &Exchange,
    mask: &MessageMask,
    response: Option<&ResponseDiagnostics>,
) -> Map<String, serde_json::Value> {
    let facts = Exchange::response_facts();
    let redirect = response
        .and_then(ResponseDiagnostics::redirect_origin)
        .or_else(|| {
            facts
                .redirect_location
                .as_ref()
                .and_then(RedirectLocation::origin)
        });
    let response = response.map(|response| (response.origin(), response.status()));
    let mut fields = exchange.route_fields(redirect, response, mask);
    if let Some(hop) = exchange.hops.last() {
        if let Some(proxy) = &hop.proxy {
            fields.insert("proxy".into(), mask.words(proxy).into());
        }
        if let Some(bound) = hop.bound {
            if let crate::kinds::Bound::Answer(deadline) = bound {
                fields.insert("limit".into(), "request-deadline".into());
                fields.insert("limitSeconds".into(), deadline.as_secs_f64().into());
            }
            fields.insert("hostLimit".into(), bound.words().into());
        }
    }
    fields
}

fn stopped_redirect(
    diagnostic: &OpenApiDiagnostic,
    exchange: &Exchange,
    mask: &MessageMask,
) -> Explanation {
    let mut fields = route_diagnostic(exchange, mask, diagnostic.response());
    let last = exchange.hops.last();
    let failure = last.and_then(Hop::failure_reason);
    let (code, reason, cause) = match exchange.stop_reason {
        Some(consent) => (
            match consent {
                RedirectConsent::Barred(_) => "RedirectNotAllowed",
                _ => "RedirectResendNotConfirmed",
            },
            consent.reason(),
            consent.message().to_owned(),
        ),
        None => {
            let cause = match (last.and_then(|hop| hop.bound), failure) {
                (Some(bound), _) => bound.words(),
                (_, Some("connection-refused")) if last.is_some_and(|hop| hop.proxy.is_some()) => {
                    "the proxy refused the connection".into()
                }
                (_, Some("connection-refused")) => "the destination refused the connection".into(),
                (_, Some("dns-resolution")) => {
                    "the destination's name could not be resolved".into()
                }
                (_, Some("tls-establishment")) => {
                    "ob could not establish TLS with the destination".into()
                }
                (_, Some("connection-or-tls")) => "ob could not connect to the destination".into(),
                _ => "ob's transport could not send the request to the destination".into(),
            };
            (
                "RedirectNotSent",
                failure.unwrap_or("redirect-not-sent"),
                cause,
            )
        }
    };
    let origin = |name| fields.get(name).and_then(serde_json::Value::as_str);
    let words = match (
        fields.get("status").and_then(serde_json::Value::as_u64),
        origin("origin"),
        origin("redirectOrigin"),
    ) {
        (Some(status), Some(from), Some(to)) => {
            format!(
                "the earlier request to {from} received status {status}. ob stopped the redirect to {to} because {cause}"
            )
        }
        _ => {
            format!("ob stopped the redirect because {cause}. The earlier request was already sent")
        }
    };
    let hint = match exchange.stop_reason {
        Some(RedirectConsent::Declined) => {
            "check the result of the earlier request before you invoke again. If the service moved, update the source or supply its new server.baseUrl in context"
        }
        Some(_) => {
            "answer at a terminal to resend the body, refresh the source, or set server.baseUrl to the new base URL in context"
        }
        None => {
            "check that the redirect destination can be reached, or correct the server address in the source or context server.baseUrl"
        }
    };
    let hints = match &exchange.stop_hint {
        Some(instead) => vec![
            "check the result of the earlier request before you invoke again".into(),
            instead.clone(),
        ],
        None => vec![hint.into()],
    };
    let remedy = diagnostic.remedy();
    report_remedy(&mut fields, remedy, mask);
    fields.insert(
        "clientCause".into(),
        json!({"code": code, "reason": reason, "message": cause}),
    );
    Explanation {
        words: Some(words),
        details: exchange.earlier_lines().collect(),
        hints,
        diagnostic: Some(fields),
        ..Default::default()
    }
}

// A URI shown without its query values can itself be the name of another
// member. Keep the exact address for a program, but do not suggest the
// display name as an edit location when that member exists.
fn edit_pointer<'a>(
    pointer: &'a str,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
) -> &'a str {
    let safe = mask.context_pointer(pointer);
    if safe == pointer
        && let Cow::Owned(shown) = context_target(pointer)
        && shown != pointer
        && let Some(context) = hints.and_then(CallHints::context)
        && context.at(&mask.words(&shown)).is_some()
        && let Some((parent, _)) = pointer.rsplit_once('/')
    {
        return parent;
    }
    safe
}

// A protected value may render as the literal name of a different
// member. Keep the cause and let call_remedy name the containing
// object. Match only the adapter's final instruction. The displayed
// value can already differ from the raw target, for example in a URI.
fn without_context_edit(
    text: &str,
    diagnostic: &OpenApiDiagnostic,
    mask: &MessageMask,
) -> Option<String> {
    use openbindings_openapi::MessageSpan::{Fixed, Value};
    const EDIT: &str = "Set context at ";
    let (cause, spans) = match diagnostic.message_spans()? {
        [spans @ .., Fixed(EDIT), Value { start, end }, Fixed(".")]
            if text.get(*end..) == Some(".") && start <= end =>
        {
            (text.get(..*start)?.strip_suffix(EDIT)?, spans)
        }
        [
            spans @ ..,
            Fixed(EDIT),
            Fixed("\""),
            Fixed(target),
            Fixed("\""),
            Fixed("."),
        ] => (text.strip_suffix(&format!("{EDIT}\"{target}\"."))?, spans),
        _ => return None,
    };
    Some(
        masked_reason(cause, 0, Some(spans), mask, usize::MAX)
            .text
            .trim_end()
            .to_owned(),
    )
}

fn fixed_words(refusal: &openbindings_openapi::Refusal, phrase: &str) -> bool {
    refusal.message_spans().is_some_and(|spans| {
        spans.iter().any(|span| {
            matches!(span, openbindings_openapi::MessageSpan::Fixed(words)
                if words.contains(phrase))
        })
    })
}

// A different body or media choice may satisfy the same header declaration.
// Identify this before converting a typed refusal to a binding finding.
// Document text in a value span cannot suppress a genuine source repair.
pub(super) fn generated_header_conflict(refusal: &openbindings_openapi::Refusal) -> bool {
    refusal.code() == "body-unsendable"
        && refusal.remedy().kind() == "description"
        && fixed_words(refusal, "does not match the pattern for header parameter ")
}

fn describe(
    diagnostic: &OpenApiDiagnostic,
    exchange: &Exchange,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
    explanation: &mut Explanation,
) {
    let mut fields = route_diagnostic(exchange, mask, diagnostic.response());
    let raw_message = diagnostic.to_string();
    let status = exchange.hops.last().and_then(|hop| hop.status);
    let remedy = diagnostic.remedy();
    let message = match (diagnostic.limit(), status) {
        _ if remedy.kind() == "context"
            && (remedy.target_was_shortened()
                || mask.context_pointer(remedy.target()) != remedy.target()
                || (remedy.target().starts_with("/credentials/")
                    && !raw_message
                        .ends_with(&format!("Set context at {:?}.", remedy.target()))))
            && let Some(cause) = without_context_edit(&raw_message, diagnostic, mask) =>
        {
            cause
        }
        (Some("limits.body_bytes"), Some(status)) => body_limit(diagnostic, status),
        _ => diagnostic_message(diagnostic, mask, usize::MAX).text,
    };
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
            explanation.details.push(format!(
                "credentials key: {}",
                crate::text::quoted(&mask.words(&key))
            ));
            fields.insert("credentialOrigin".into(), key.into());
        }
        if let Some(class) = diagnostic.class() {
            fields.insert("class".into(), class.as_str().into());
            explanation
                .details
                .push(format!("refusal class: {}", class.as_str()));
        }
    }
    let code = diagnostic.refusal().map_or("", |refusal| refusal.code());
    // Keep a real context pointer for a program. A credential match
    // shortens it to a containing object. URI display alone only affects
    // the text for people, through [context_target].
    report_remedy(&mut fields, remedy, mask);
    let omit_optional_body = code == "body-unsendable"
        && remedy.kind() == "input"
        && raw_message.ends_with(" Leave the body out.");
    let says = |phrase| diagnostic.refusal().is_some_and(|r| fixed_words(r, phrase));
    if matches!(code, "security-unusable" | "parameter-required-absent")
        && let Some(binding) = hints.and_then(CallHints::binding)
        && let Some(operation) = super::description::bound_operation(binding)
    {
        let data = binding.data();
        let data = data.as_ref().map(|data| data.view());
        // Any other parameter lacks its value whatever the login is.
        let by_login = super::keys::is_awaited(&operation, data, remedy.target());
        if by_login {
            (explanation.details).extend(filling_logins(&operation, data, mask));
        }
        // The kind refuses for the logins that are left, and does not say that the
        // chosen one is none of them.
        if by_login || code == "security-unusable" {
            (explanation.details).extend(unknown_choice(&operation, hints, mask));
        }
    }
    let body_media_named = code == "body-unsendable"
        && remedy.kind() == "bindingData"
        && remedy.target() == "/media"
        && says("Set the binding's media to ")
        && (says("The selected request media ") || says(" to send the value as JSON."));
    if explanation.hints.is_empty()
        && !diagnostic.refusal().is_some_and(generated_header_conflict)
        && !omit_optional_body
        && !body_media_named
        && (diagnostic.response().is_none()
            || diagnostic.limit().is_some()
            || diagnostic.response_reason().is_some_and(|reason| {
                !matches!(
                    reason,
                    openbindings_openapi::ResponseReason::ResponseMediaUndeclared
                        | openbindings_openapi::ResponseReason::MalformedJson
                )
            }) && diagnostic
                .response()
                .is_some_and(|response| response.status() < 400))
    {
        // A valid expression can exceed this evaluator's ability to
        // project an exact answer. Keep the location and effect evidence.
        let recovery = match diagnostic.response_reason() {
            Some(openbindings_openapi::ResponseReason::ExpressionDeclined) => "expression-declined",
            Some(openbindings_openapi::ResponseReason::ExpressionLimit) => "expression-limit",
            _ => code,
        };
        explanation.hints.extend(call_remedy(
            recovery,
            remedy,
            hints,
            mask,
            diagnostic.response().is_some() || status.is_some(),
        ));
    }
    let json_selector = (body_media_named && says("to send the value as JSON."))
        .then(|| {
            use openbindings_openapi::MessageSpan::{Fixed, Value};
            let refusal = diagnostic.refusal()?;
            let spans = refusal.message_spans()?;
            spans.windows(2).find_map(|pair| match pair {
                [Fixed(words), Value { start, end }]
                    if words.contains("Set the binding's media to ") =>
                {
                    refusal.message()?.get(*start..*end)
                }
                _ => None,
            })
        })
        .flatten();
    if let Some(media) = json_selector
        && let Some(binding) = hints.and_then(CallHints::binding)
    {
        let pointer = format!(
            "/bindings/{}/data/media",
            pointer_key(&mask.words(binding.key()))
        );
        explanation.hints.insert(
            0,
            format!(
                "to keep the operation's input and send it as JSON, set {} to {}",
                crate::text::visible(&pointer),
                mask.words(media)
            ),
        );
    }
    if code == "body-unsendable"
        && let Some(hints) = hints
        && let Some(binding) = hints.binding()
        && (json_selector.is_some() || says("The operation's input schema excludes a string here."))
        && super::has_input_proposal(binding, hints.stored_context().cloned())
    {
        let step = if json_selector.is_some() {
            "if the service accepts text, take the proposed string input with"
        } else {
            "take the proposed input with"
        };
        explanation
            .hints
            .push(format!("{step} {}", hints.apply_binding()));
    }
    if let Some(limit) = diagnostic.limit() {
        fields.insert("limit".into(), limit.into());
    }
    let client_cause = diagnostic
        .source()
        .and_then(|e| e.downcast_ref::<Diagnostic>());
    if let Some(cause) = client_cause {
        let code = format!("{:?}", cause.code());
        // The adapter words the client's code and structured reason for a
        // person, without raw host data.
        let (raw_cause, cause) = match diagnostic.client_message() {
            Some(raw) => {
                let shown = mask.words(&raw);
                (raw, shown)
            }
            None => {
                let raw = cause.to_string();
                let shown = mask.show(&raw, None, usize::MAX).text;
                (raw, shown)
            }
        };
        let mut client = json!({"code": code, "message": cause});
        // The native client supplies these fixed categories beside its error.
        // Other host detail can contain arbitrary text.
        let reason = exchange.hops.last().and_then(Hop::failure_reason);
        if let Some(reason) = reason {
            client["reason"] = reason.into();
        }
        fields.insert("clientCause".into(), client);
        if !raw_message.contains(&raw_cause) {
            explanation.details.push(format!("client cause: {cause}"));
        }
    }
    if let Some(response) = diagnostic.response() {
        if let Some(reason) = diagnostic.response_reason() {
            fields.insert("reason".into(), qualified(reason.code()).into());
            if reason == openbindings_openapi::ResponseReason::ResponseMediaUndeclared {
                explanation
                    .hints
                    .push(undeclared_media_hint(response.status(), hints, mask));
            } else if reason == openbindings_openapi::ResponseReason::MalformedJson {
                explanation.hints.push("the service labelled this content as JSON, but it is not well-formed JSON. The service needs to correct it. No binding member, including responseMedia, changes how labelled content is read".into());
            }
        }
        let facts = Exchange::response_facts();
        if let Some(step) = redirect_step(
            client_cause.map(Diagnostic::code),
            facts.redirect_location,
            response.redirect_origin().is_some(),
        ) {
            explanation.hints.push(step.into());
        }
        if let Some(origin) = fields
            .get("redirectOrigin")
            .and_then(serde_json::Value::as_str)
        {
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
                if matches!(response.status(), 429 | 503)
                    && explanation.hints.is_empty()
                    && !field.cut()
                {
                    let value = field.text.trim();
                    if let Ok(seconds) = value.parse::<u64>() {
                        let unit = if seconds == 1 { "second" } else { "seconds" };
                        explanation.hints.push(format!(
                            "wait {seconds} {unit} before sending the call again"
                        ));
                    } else if value.ends_with(" GMT") {
                        explanation
                            .hints
                            .push(format!("wait until {value} before sending the call again"));
                    }
                }
            }
            if let Some(content) = &d.content {
                if let Some(media) = facts.media_type {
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
    match &explanation.words {
        Some(_) if exchange.diagnosed.is_none() => explanation.details.insert(0, words),
        None => explanation.words = Some(words),
        _ => {}
    }
    explanation.diagnostic = Some(fields);
}

// A context pointer may already have been shortened by the adapter.
// The host may also withhold a member. A display-only abbreviation
// does not change the address reported to programs.
fn report_remedy(
    fields: &mut Map<String, serde_json::Value>,
    remedy: &openbindings_openapi::Remedy,
    mask: &MessageMask,
) {
    let target = reported_target(remedy.kind(), remedy.target(), mask);
    if remedy.kind() == "context" && (remedy.target_was_shortened() || target != remedy.target()) {
        fields.insert("remedyTargetShortened".into(), true.into());
    }
    fields.insert(
        "remedy".into(),
        json!({"kind":remedy.kind(),"target":target}),
    );
}

// The pinned adapter gives these rules fixed names. A credential can
// coincide with part or all of a name. Keep other targets protected,
// including a context member that happens to be named after a rule.
fn reported_target(kind: &str, target: &str, mask: &MessageMask) -> String {
    match (kind, target) {
        ("context", pointer) => mask.context_pointer(pointer).to_owned(),
        ("implementationLimit", "limits.redirects") => target.to_owned(),
        ("ruledLimit", "OA31-074" | "OA31-098" | "OA32-026" | "OA32-030" | "OA32-041") => {
            target.to_owned()
        }
        _ => mask.words(target),
    }
}

/// OA31-098 can rule out every login when a fixed query literal occupies
/// the key name without supplying an effective parameter. The caller cannot
/// change the fixed query.
pub(super) const QUERY_KEY_STEP: &str = "ob cannot send an API key in the query under this name. The service would have to offer another login or another name for the key";

/// Render a kind-relative target in the document and command the caller uses.
fn call_remedy(
    code: &str,
    remedy: &openbindings_openapi::Remedy,
    hints: Option<&dyn CallHints>,
    mask: &MessageMask,
    response: bool,
) -> Option<String> {
    let kind = remedy.kind();
    let pointer = if kind == "context" {
        edit_pointer(remedy.target(), hints, mask)
    } else {
        remedy.target()
    };
    let shortened = pointer != remedy.target() || remedy.target_was_shortened();
    let target = match kind {
        "resource" => mask.words(&crate::text::resource_url(remedy.target())),
        // The names of ob's settings.
        "implementationLimit" => remedy.target().to_owned(),
        "context" => mask.words(&context_target(pointer)),
        _ => reported_target(kind, remedy.target(), mask),
    };
    let left_out = if shortened
        && !remedy.target_was_shortened()
        && mask.context_pointer(remedy.target()) == remedy.target()
    {
        ". The displayed name matches another context member. Use the exact name in the description or remedy.target with -F json"
    } else if kind == "context" {
        context_note(pointer)
    } else {
        ""
    };
    let binding = hints.and_then(CallHints::binding);
    let show = |part: &str| hints.and_then(|hints| hints.show(part));
    let show_source = || binding.and_then(|b| show(&format!("sources/{}", b.source_key())));
    if code == "document-retrieval-unimplemented"
        && let Some(hints) = hints
        && let (Some(command), Some(location)) =
            (hints.add_source(), hints.source_location("location"))
    {
        return Some(embedding_hint(&mask.words(&location), |from| {
            format!("{command}{from} --replace")
        }));
    }
    if code == "security-unusable"
        && hints
            .and_then(CallHints::context)
            .and_then(|ctx| ctx.at("/server/baseUrl"))
            .and_then(JsonRef::as_str)
            .and_then(|url| url::Url::parse(&url).ok())
            .is_some_and(|url| url.scheme() == "http")
    {
        return Some("if the operation needs a bearer token, set server.baseUrl in context to the service's HTTPS base URL".into());
    }
    // A masked credential pointer can end at the root of the context.
    let inside;
    let context_member = if target.is_empty() {
        "the context object"
    } else if shortened {
        inside = format!("the affected member under {target}");
        &inside
    } else {
        &target
    };
    if kind == "context"
        && matches!(
            code,
            "credential-form-invalid"
                | "credential-unsendable"
                | "credential-collision"
                | "parameter-value-unsendable"
        )
        && let Some(repair) = hints.and_then(|h| h.supplied_credential_repair(context_member))
    {
        return Some(repair + left_out);
    }
    if kind == "context"
        && matches!(code, "credential-unsendable" | "credential-form-invalid")
        && let Some(repair) =
            hints.and_then(|h| h.stored_credential_repair(remedy.target(), context_member))
    {
        return Some(repair + left_out);
    }
    Some(match kind {
        "description" => description_remedy(&target, show_source().as_deref()),
        "sourceData" => source_data_remedy(
            binding.map(|b| mask.words(&b.source_key())).as_deref(),
            &target,
            show_source().as_deref(),
        ),
        "bindingData" => {
            let part = binding.map(|b| format!("bindings/{}", b.key()));
            let pointer = binding.map_or_else(
                || format!("binding data{target}"),
                |b| {
                    let key = pointer_key(&mask.words(b.key()));
                    format!("/bindings/{key}/data{target}")
                },
            );
            let step = if matches!(code, "expression-declined" | "expression-limit") {
                let why = if code == "expression-limit" {
                    "the evaluator reached a resource limit"
                } else {
                    "the evaluator could not determine the result"
                };
                if response {
                    format!("{why} at {pointer}. Check earlier outputs and the call report before retrying")
                } else {
                    format!("{why} at {pointer}")
                }
            } else if code == "request-media-unchosen" {
                let types = match binding.and_then(forms::open_form_has_file) {
                    Some(true) => {
                        format!("{}, the type that sends a file as a file", forms::MULTIPART)
                    }
                    Some(false) => format!(
                        "the type the service expects, {} or {}",
                        forms::URL_ENCODED,
                        forms::MULTIPART
                    ),
                    None => "the type the service expects".into(),
                };
                format!("set {pointer} in the OBI document to {types}")
            } else {
                format!("correct {pointer} in the OBI document")
            };
            match part.as_deref().and_then(show) {
                Some(command) => format!("{step}. {command} shows the binding"),
                None => step,
            }
        }
        "obiDocument" => {
            let step = format!("correct {} in the OBI document", target_path(&target));
            let part = remedy.target().strip_prefix('/').and_then(|pointer| {
                let (map, rest) = pointer.split_once('/')?;
                let key = rest
                    .split('/')
                    .next()?
                    .replace("~1", "/")
                    .replace("~0", "~");
                Some(format!("{map}/{key}"))
            });
            match part.as_deref().and_then(show) {
                Some(command) => format!("{step}. {command} shows the entry"),
                None => step,
            }
        }
        "context" => {
            let member = match pointer {
                _ if shortened => context_member.to_owned(),
                "/server/baseUrl" => "context member server.baseUrl".into(),
                "/security" => "the security choice".into(),
                "" => "the context object".into(),
                _ => format!("context member {target}"),
            };
            format!(
                "supply {member} with --context @FILE, or store it with ob context set{left_out}"
            )
        }
        "input" if hints.is_some_and(CallHints::step_input) => {
            if code == "second-input" {
                "correct the conflicting contributions to the receiving step".into()
            } else {
                format!("correct {} in the input to the receiving step", target_path(&target))
            }
        }
        "input" if code == "second-input" => "correct the conflicting contributions in --input".into(),
        "input" => format!(
            "correct {} in the call input supplied with --input",
            target_path(&target)
        ),
        "resource" => format!(
            "supply the resource {target} in the source description or give its publisher's bundled description"
        ),
        "implementationLimit" if target == "limits.redirects" => {
            "bind directly to the final URI or ask the service to shorten its redirect chain".into()
        }
        "implementationLimit" if target == "limits.nodes" => {
            let maximum = crate::text::grouped(super::options().limits.nodes);
            if response {
                format!(
                    "ob has a fixed limit of {maximum} JSON values per response, or per record or event of a stream. Ask for a smaller one if the operation offers a way, such as a page size or a filter."
                )
            } else {
                format!(
                    "supply a smaller input to stay within ob's fixed limit of {maximum} JSON values"
                )
            }
        }
        "implementationLimit" if target == "limits.body_bytes" && response => {
            "ask for a smaller response, or smaller records or events of a stream, if the operation offers a way, such as a page size or a filter".into()
        }
        "implementationLimit" => {
            format!("reduce the data or work to stay within ob's fixed OpenAPI limit {target}")
        }
        // A missing feature name gives no useful hint. For these form fields the
        // writer already explains its limit. Editing the description cannot
        // make the service accept a different encoding.
        "implementation" if matches!(remedy.target(), "" | "nested form content" | "whole-query field encoding") => return None,
        "implementation" => {
            format!("choose a binding or source description ob can use without {target}")
        }
        "ruledLimit" if target.is_empty() => return None,
        "ruledLimit" if target == "OA31-098" => QUERY_KEY_STEP.into(),
        "ruledLimit" => format!("keep the call within OpenBindings rule {target}"),
        // The service's status and the exchange supply the specific response hints.
        "service" => return None,
        _ => return None,
    })
}

/// A pointer into the context, for a person to read: the name of a login in it
/// as [crate::text::login_name] shows it.
pub(super) fn context_target(target: &str) -> Cow<'_, str> {
    let parts = target
        .strip_prefix("/credentials/")
        .and_then(|rest| rest.split_once('/'));
    let Some((origin, name)) = parts else {
        return target.into();
    };
    let decoded = name.replace("~1", "/").replace("~0", "~");
    match crate::text::login_name(&decoded) {
        Cow::Borrowed(_) => target.into(),
        Cow::Owned(shown) => {
            let shown = format!("/credentials/{origin}/{}", pointer_key(&shown));
            crate::text::visible(&shown).into_owned().into()
        }
    }
}

/// What to add to a sentence with [context_target], where that left something out.
pub(super) fn context_note(target: &str) -> &'static str {
    match context_target(target) {
        Cow::Borrowed(_) => "",
        Cow::Owned(_) => {
            ". The login's name is a URI, shown here without its userinfo and the values of its query. The description has the exact name, and so has remedy.target with -F json"
        }
    }
}

pub(super) fn target_path(target: &str) -> &str {
    if target.is_empty() {
        "the root value"
    } else {
        target
    }
}

pub(super) fn pointer_key(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub(super) fn description_remedy(target: &str, show: Option<&str>) -> String {
    let at = if target.is_empty() {
        String::new()
    } else {
        format!(" at {target}")
    };
    let step = format!(
        "correct the OpenAPI description{at} and update the source with ob source add --replace"
    );
    match show {
        Some(command) => {
            format!("{step}. {command} shows the source with its embedded description")
        }
        None => step,
    }
}

pub(super) fn source_data_remedy(source: Option<&str>, target: &str, show: Option<&str>) -> String {
    let path = source.map_or_else(
        || format!("source data{target}"),
        |key| format!("/sources/{}/data{target}", pointer_key(key)),
    );
    let step = format!("correct {path} in the OBI document");
    match show {
        Some(command) => format!("{step}. {command} shows the source"),
        None => step,
    }
}

fn redirect_step(
    cause: Option<Code>,
    location: Option<RedirectLocation>,
    moved: bool,
) -> Option<&'static str> {
    match (cause, location, moved) {
        (Some(Code::CredentialOrigin), _, _)
        | (None, Some(RedirectLocation::Sendable(_)), true) => Some(
            "if the publisher confirms the service moved there, refresh the source or set server.baseUrl to its new base URL. Credentials in context are specific to that origin",
        ),
        (None, Some(RedirectLocation::Unusable(_)), _) => {
            Some("the service needs to correct the redirect it sent")
        }
        _ => None,
    }
}
fn undeclared_media_hint(status: u16, hints: Option<&dyn CallHints>, mask: &MessageMask) -> String {
    let facts = Exchange::response_facts();
    let media = facts
        .media_type
        .as_deref()
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .unwrap_or("the received media type");
    let mut hint = format!(
        "if the service is right and the description wrong, correct a copy to declare {media} for status {status}"
    );
    if let Some(hints) = hints
        && let Some(binding) = hints.binding()
    {
        let data = binding.source().data();
        let location = data
            .as_ref()
            .and_then(|data| data.get("location")?.as_str())
            .map(|url| format!(" --location {}", mask.words(&crate::text::hint_url(&url))))
            .unwrap_or_default();
        if let Some(command) = hints.readd_source(&format!(" --from '<file>'{location} --replace"))
        {
            hint.push_str(&format!(", then:\n    {command}"));
            if binding
                .data()
                .is_some_and(|data| data.get("responseMedia").is_some())
            {
                hint.push_str(&format!(
                "\n  Check the binding's selector with:\n    {}\n  If the check offers a proposal for the binding, apply it with:\n    {}\n  If it offers no proposal and the selector differs from {media}, edit responseMedia in the binding's data to select {media}.",
                hints.check_source(),
                hints.apply_binding()
                ));
            }
        }
    }
    hint
}

/// The source command supplies a quoted location and its other operands.
pub fn embedding_hint(location: &str, add: impl FnOnce(&str) -> String) -> String {
    let command = add(&format!(" --from {location}"));
    format!(
        "--from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:\n    {command}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Bound;
    use std::time::Duration;

    #[tokio::test]
    async fn only_the_host_redirect_setting_keeps_its_fixed_name() {
        Exchange::observe(false, async {
            Exchange::withhold(["limits".into()]);
            let mask = MessageMask::for_call(None);
            let target = |kind, name| reported_target(kind, name, &mask);
            assert_eq!(
                target("implementationLimit", "limits.redirects"),
                "limits.redirects"
            );
            assert_eq!(
                target("implementationLimit", "limits.redirects/extra"),
                "<masked>.redirects/extra"
            );
            assert_eq!(
                target("description", "/limits.redirects"),
                "/<masked>.redirects"
            );
            assert_eq!(target("context", "/limits.redirects"), "");
        })
        .await;
    }

    #[tokio::test]
    async fn only_fixed_rules_keep_a_matching_name_in_the_report() {
        Exchange::observe(false, async {
            Exchange::withhold(["OA31".into(), "OA32".into()]);
            let mask = MessageMask::for_call(None);
            let show = |kind, target| reported_target(kind, target, &mask);
            for rule in ["OA31-074", "OA31-098", "OA32-026", "OA32-030", "OA32-041"] {
                assert_eq!(show("ruledLimit", rule), rule);
                assert_ne!(show("context", rule), rule);
            }
            assert_eq!(show("ruledLimit", "OA31-074/field"), "<masked>-074/field");
            assert_eq!(show("context", "/OA31-074"), "");
            assert_eq!(show("ruledLimit", "OA31-098/field"), "<masked>-098/field");
            assert_eq!(show("ruledLimit", "OA31-999"), "<masked>-999");
            assert_eq!(show("context", "/OA31-098"), "");
            assert_eq!(show("description", "/OA31-098"), "/<masked>-098");
            assert_eq!(show("ruledLimit", "OA32-999"), "<masked>-999");
            assert_eq!(show("ruledLimit", "OA32-030/field"), "<masked>-030/field");
            assert_eq!(show("context", "/OA32-030"), "");
            assert_eq!(show("ruledLimit", ""), "");
        })
        .await;
    }

    #[tokio::test]
    async fn a_context_address_stops_before_a_protected_token() {
        Exchange::observe(false, async {
            Exchange::withhold([
                "secret".into(),
                "two/words".into(),
                "/boundary".into(),
                "two~words".into(),
            ]);
            let mask = MessageMask::for_call(None);
            let show = |target| reported_target("context", target, &mask);
            assert_eq!(show("/credentials/host/secret"), "/credentials/host");
            assert_eq!(show("/credentials/host/ésecret"), "/credentials/host");
            assert_eq!(show("/credentials/host/two/words"), "/credentials/host");
            assert_eq!(
                show("/credentials/host/some-two~1words"),
                "/credentials/host"
            );
            assert_eq!(show("/credentials/host/two~0words"), "/credentials/host");
            assert_eq!(
                show("/credentials/host/two~01words"),
                "/credentials/host/two~01words"
            );
            assert_eq!(show("/credentials/host/boundary"), "/credentials/host");
            assert_eq!(show("/credentials/secret/other"), "/credentials");
            assert_eq!(show("/secret/host/key"), "");
            for exact in ["", "/credentials/host/<masked>", "/credentials/host/A~1~0"] {
                assert_eq!(show(exact), exact);
            }
            assert_eq!(reported_target("input", "/secret", &mask), "/<masked>");
        })
        .await;
    }

    #[test]
    fn a_choice_is_named_by_how_the_call_carries_it() {
        for (context, carried) in [
            (r#"{"security":[]}"#, "without credentials"),
            (r#"{"security":["one"]}"#, "with one"),
            (r#"{"security":["two","one"]}"#, "with one and two"),
            (
                r##"{"security":["https://u:pw@docs.test/a?key=pw#one"]}"##,
                "with https://docs.test/a?key=<masked>#one",
            ),
        ] {
            assert_eq!(with(&JsonValue::parse(context).unwrap(), &[]), carried);
        }
    }

    #[tokio::test]
    async fn adjacent_value_spans_can_echo_one_sent_value() {
        use openbindings_openapi::MessageSpan::{Fixed, Value};
        Exchange::observe(false, async {
            Exchange::sent(["/payload/name".to_owned()]);
            let spans = [
                Fixed("/payload/name "),
                Value { start: 14, end: 22 },
                Value { start: 22, end: 27 },
            ];
            let shown = masked_reason(
                "/payload/name /payload/name",
                0,
                Some(&spans),
                &MessageMask::for_call(None),
                usize::MAX,
            );
            assert_eq!(shown.text, "/payload/name <masked>");
        })
        .await;
    }

    #[test]
    fn a_pointer_to_a_login_named_by_a_uri_is_shown_without_what_can_hold_a_secret() {
        let at = "/credentials/https:~1~1api.test/";
        let target = format!("{at}https:~1~1u:pw@docs.test~1a.json?key=pw#~1c~1k");
        let shown = format!("{at}https:~1~1docs.test~1a.json?key=<masked>#~1c~1k");
        assert_eq!(context_target(&target), shown);
        assert!(context_note(&target).contains("exact name"));
        for target in [
            "/credentials/https:~1~1api.test/Key~1~0",
            "/credentials/https:~1~1api.test/https:~1~1docs.test~1a.json#~1c~1k",
            "/server/baseUrl",
            "/security",
            "",
        ] {
            assert_eq!(context_target(target), target);
            assert_eq!(context_note(target), "");
        }
    }

    /// A user name of one letter is hidden where a value repeats it, and does
    /// not cut up the words around it. How short it is decides nothing.
    #[tokio::test]
    async fn a_credential_is_masked_in_values_and_not_in_fixed_words() {
        use openbindings_openapi::MessageSpan::{Fixed, Value};
        Exchange::observe(false, async {
            Exchange::withhold(["t".into(), "key at".into()]);
            let mask = MessageMask::for_call(None);
            let shown = |text: &str, spans: Option<&[_]>| {
                masked_reason(text, 0, spans, &mask, usize::MAX).text
            };
            let spans = [
                Fixed("the status text "),
                Value { start: 16, end: 20 },
                Fixed(" at the end"),
            ];
            assert_eq!(
                shown("the status text item at the end", Some(&spans)),
                "the status text i<masked>em at the end"
            );
            // One that runs from a value into the words is hidden whole.
            assert_eq!(
                shown("the status text -key at the end", Some(&spans)),
                "the status text -<masked> the end"
            );
            // Without spans it is not known which words are fixed.
            assert_eq!(shown("a text", None), "a <masked>ex<masked>");
        })
        .await;
    }

    #[tokio::test]
    async fn route_origins_and_unrecognized_host_details_have_different_masking_rules() {
        Exchange::observe(false, async {
            let mut first = Hop {
                origin: "https://first.example.test".into(),
                status: Some(302),
                dispatched: true,
                failure: None,
                bound: None,
                credentials: vec![],
                proxy: None,
            };
            let last = Hop {
                origin: "https://next.example.test".into(),
                proxy: Some("proxy.example.test:8080".into()),
                status: None,
                dispatched: false,
                failure: Some("connection refused".into()),
                ..first.clone()
            };
            Exchange::sent(["example.test".into(), "connection".into()]);
            Exchange::withhold(["FIRST".into()]);
            let request = crate::kinds::MaskedRequest {
                full: "GET /read".into(),
                preview: None,
                without_query: None,
            };
            Exchange::record_request(first.clone(), request.clone());
            Exchange::record_request(last, request);
            let exchange = Exchange::current().unwrap();
            let fields = exchange_fields(&exchange);
            assert!(fields.get("redirectedFrom").is_none());
            assert_eq!(fields["proxy"], "proxy.example.test:8080");
            assert_eq!(fields["origin"], "https://<masked>.example.test");
            assert_eq!(fields["redirectOrigin"], "https://next.<masked>");
            assert_eq!(fields["request"], "GET /read");
            assert_eq!(fields["status"], 302);
            assert!(exchange.said().unwrap().contains("through the proxy proxy.example.test:8080: connection refused"));
            assert_eq!(exchange.redirected_content().unwrap(), "content from https://next.<masked>, where a redirect from https://<masked>.example.test led");
            first.failure = Some("connection refused at example.test".into());
            let exchange = Exchange { hops: vec![first], ..Default::default() };
            assert!(exchange.said().unwrap().ends_with("<masked> refused at <masked>"));
        })
        .await;
    }

    #[test]
    fn only_a_request_deadline_sets_the_host_deadline_fields() {
        for bound in [None, Some(Bound::Answer(Duration::from_secs(30)))] {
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

#[cfg(test)]
#[test]
fn credentials_for_a_redirected_origin_name_the_source_repair() {
    for step in [
        redirect_step(Some(Code::CredentialOrigin), None, false),
        redirect_step(
            None,
            Some(RedirectLocation::Sendable("https://example.test".into())),
            true,
        ),
    ] {
        let step = step.unwrap();
        assert!(step.contains("Credentials in context are specific to that origin"));
        assert!(step.contains("refresh the source or set server.baseUrl to its new base URL"));
    }
    assert!(
        redirect_step(
            None,
            Some(RedirectLocation::Sendable("https://example.test".into())),
            false
        )
        .is_none()
    );
}
