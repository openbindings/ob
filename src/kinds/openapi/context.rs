use super::*;
use dynamic_openapi_client::{
    Credential,
    inspect::{
        EffectiveOperationDescription as Description, SecurityAlternative, SecurityRequirement,
        SecurityScheme,
    },
};
use openbindings_context::{Context, ContextChallenge};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) enum Security {
    Ready {
        choice: Option<usize>,
        credentials: Vec<(String, Credential)>,
    },
    Missing(ContextChallenge),
}

fn usable(alt: &SecurityAlternative) -> bool {
    alt.requirements.iter().all(|r| {
        !matches!(r.name.as_str(), "documentToken" | "serverOrigin")
            && matches!(
                r.scheme,
                SecurityScheme::Bearer { .. }
                    | SecurityScheme::OAuth2 { .. }
                    | SecurityScheme::ApiKey { .. }
            )
    })
}
pub(super) fn supported(d: &Description) -> Result<()> {
    if d.security.is_empty() || d.security.iter().any(usable) {
        Ok(())
    } else {
        Err(PROFILE)
    }
}

fn property(req: &SecurityRequirement) -> Value {
    let mut property = json!({"type":"string","minLength":1,"writeOnly":true});
    if let Some(description) = req
        .declaration
        .target
        .get("description")
        .and_then(|s| s.as_str().map(str::to_owned))
    {
        property["description"] = json!(description);
    }
    if let SecurityScheme::OAuth2 { flows } = &req.scheme
        && let Some(f) = flows.iter().find(|f| f.flow == "authorizationCode")
        && let (Some(auth), Some(token)) = (&f.authorization_url, &f.token_url)
    {
        property["oauth2"] = json!({"authorizationUrl":auth,"tokenUrl":token,"scopes":f.scopes});
    }
    property
}

pub(super) fn server_origin(context: Option<&Context>) -> Result<Option<&str>> {
    let Some(v) = context.and_then(|c| c.value().value().get("serverOrigin")) else {
        return Ok(None);
    };
    let origin = v.as_str().ok_or(PROFILE)?;
    dynamic_openapi_client::uri::origin(origin).map_err(|_| PROFILE)?;
    let authority = origin
        .split_once("://")
        .map(|(_, a)| a.strip_suffix('/').unwrap_or(a))
        .ok_or(PROFILE)?;
    if authority.contains(['/', '?', '#']) {
        return Err(PROFILE);
    }
    Ok(Some(origin))
}

pub(super) fn origin_challenge() -> Result<ContextChallenge> {
    ContextChallenge::try_from(exact(&json!({
        "message":"Supply the HTTP API origin for this source.",
        "schema":{"type":"object","required":["serverOrigin"],"properties":{
            "serverOrigin":{"type":"string","format":"uri","title":"HTTP API origin",
              "description":"The permitted scheme, host and optional port of the API."}}}
    }))?)
    .map_err(|_| CARRIER)
}

pub(super) fn security(
    d: &Description,
    context: Option<&Context>,
    source_origin: Option<&str>,
) -> Result<Security> {
    let explicit = server_origin(context)?;
    let server = d.servers.first().ok_or(PROFILE)?;
    if source_origin.is_none() && explicit.is_none() && !server.url.contains("://") {
        return Ok(Security::Missing(origin_challenge()?));
    }
    if d.security.is_empty() {
        return Ok(Security::Ready {
            choice: None,
            credentials: Vec::new(),
        });
    }
    let alternatives = || d.security.iter().enumerate().filter(|(_, alt)| usable(alt));
    let secret = |name: &str| {
        context
            .and_then(|c| c.value().value().get(name))
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
    };
    if let Some((index, alt)) =
        alternatives().find(|(_, alt)| alt.requirements.iter().all(|r| secret(&r.name).is_some()))
    {
        let mut credentials = Vec::new();
        for req in &alt.requirements {
            // A live document cannot expand the destination of a credential.
            let scope = explicit.or(source_origin).unwrap_or(&server.url);
            let Ok(allowed) = dynamic_openapi_client::uri::origin(scope) else {
                return Ok(Security::Missing(origin_challenge()?));
            };
            if let Ok(target) = dynamic_openapi_client::uri::origin(&server.url)
                && allowed != target
            {
                if explicit.is_none() {
                    return Ok(Security::Missing(origin_challenge()?));
                }
                return Err(Problem(
                    "example.openapi.credential-origin",
                    "The supplied HTTP API origin does not match the selected server.",
                ));
            }
            let value = secret(&req.name).ok_or(PROFILE)?;
            let credential = match &req.scheme {
                SecurityScheme::ApiKey { .. } => Credential::api_key(value, vec![allowed]),
                _ => Credential::bearer(value, vec![allowed]),
            };
            credentials.push((req.name.clone(), credential));
        }
        return Ok(Security::Ready {
            choice: Some(index),
            credentials,
        });
    }
    let mut branches = Vec::new();
    let mut bytes = 0usize;
    for (_, alt) in alternatives() {
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for req in &alt.requirements {
            // A small artifact can refer to a large shared declaration many times.
            // Bound challenge expansion before cloning descriptions or scope maps.
            bytes = bytes
                .saturating_add(req.declaration.target.raw().len().max(256))
                .saturating_add(req.name.len().saturating_mul(3));
            if bytes > MAX_BYTES {
                return Err(CARRIER);
            }
            required.push(req.name.as_str());
            properties.insert(&req.name, property(req));
        }
        branches.push(json!({"type":"object","title":required.join(" + "),
            "required":required,"properties":properties}));
    }
    if branches.is_empty() {
        return Err(PROFILE);
    }
    let schema = if branches.len() == 1 {
        branches.pop().ok_or(PROFILE)?
    } else {
        json!({"anyOf":branches})
    };
    let challenge = ContextChallenge::try_from(exact(
        &json!({"message":"The HTTP API requires credentials.", "schema":schema}),
    )?)
    .map_err(|_| CARRIER)?;
    Ok(Security::Missing(challenge))
}
