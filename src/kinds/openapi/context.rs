use super::*;
use dynamic_openapi_client::{
    Credential,
    inspect::{
        EffectiveOperationDescription as Description, SecurityAlternative, SecurityRequirement,
        SecurityScheme, ServerDescription,
    },
};
use openbindings_context::{Context, ContextChallenge};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) enum Security {
    Ready {
        choice: Option<usize>,
        credentials: Vec<(String, Credential)>,
        /// The one origin every request must go to, when the source is read
        /// live or context names the API origin. An embedded document's own
        /// servers are not restricted.
        destination: Option<String>,
    },
    Missing(ContextChallenge),
    /// The call would go to this origin, outside the supplied `serverOrigin`.
    Outside(String),
}

/// An alternative naming a scheme the description does not declare is
/// unusable, and is never the anonymous one, though it lists no
/// requirement: OpenAPI requires each name to have a scheme.
fn usable(alt: &SecurityAlternative) -> bool {
    alt.undefined_schemes.is_empty()
        && alt.requirements.iter().all(|r| {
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

/// A person's name for what a requirement takes.
fn kind_of(req: &SecurityRequirement) -> &'static str {
    match req.scheme {
        SecurityScheme::ApiKey { .. } => "API key",
        _ => "Access token",
    }
}

/// What a bearer token's value is, for a prompt: the token is sent as
/// `Bearer <token>`, so the person gives the token alone.
const TOKEN_ALONE: &str = "The token alone, without \"Bearer \".";

fn property(req: &SecurityRequirement, title: String) -> Value {
    let mut property = json!({"type":"string","minLength":1,"writeOnly":true,"title":title});
    let declared = req
        .declaration
        .target
        .get("description")
        .and_then(|s| s.as_str().map(str::trim).map(str::to_owned))
        .filter(|s| !s.is_empty());
    let bearer = matches!(
        req.scheme,
        SecurityScheme::Bearer { .. } | SecurityScheme::OAuth2 { .. }
    );
    let description = match (declared, bearer) {
        (Some(d), true) if d.ends_with(['.', '!', '?']) => Some(format!("{d} {TOKEN_ALONE}")),
        (Some(d), true) => Some(format!("{d}. {TOKEN_ALONE}")),
        (None, true) => Some(TOKEN_ALONE.to_owned()),
        (declared, false) => declared,
    };
    if let Some(description) = description {
        property["description"] = json!(description);
    }
    if let SecurityScheme::OAuth2 { flows } = &req.scheme {
        // The authorization server's facts, preferring the authorization
        // code flow, and the scopes this requirement needs (context README).
        let rank = |flow: &str| {
            [
                "authorizationCode",
                "implicit",
                "clientCredentials",
                "password",
            ]
            .iter()
            .position(|f| *f == flow)
            .unwrap_or(4)
        };
        let mut ordered = flows.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|f| rank(&f.flow));
        let mut oauth2 = serde_json::Map::new();
        if let Some(url) = ordered.iter().find_map(|f| f.authorization_url.as_ref()) {
            oauth2.insert("authorizationUrl".into(), json!(url));
        }
        if let Some(url) = ordered.iter().find_map(|f| f.token_url.as_ref()) {
            oauth2.insert("tokenUrl".into(), json!(url));
        }
        if !req.scopes.is_empty() {
            let scopes = req
                .scopes
                .iter()
                .map(|scope| {
                    let about = ordered.iter().find_map(|f| f.scopes.get(scope));
                    (scope, about.map_or("", String::as_str))
                })
                .collect::<BTreeMap<_, _>>();
            oauth2.insert("scopes".into(), json!(scopes));
        }
        if !oauth2.is_empty() {
            property["oauth2"] = Value::Object(oauth2);
        }
    }
    property
}

/// A person's name for an alternative, from what each requirement is.
fn title(alt: &SecurityAlternative) -> String {
    alt.requirements
        .iter()
        .enumerate()
        .map(|(i, r)| match (&r.scheme, i) {
            (SecurityScheme::ApiKey { .. }, _) => "API key",
            (_, 0) => "Access token",
            _ => "access token",
        })
        .collect::<Vec<_>>()
        .join(" and ")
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
    serve_challenge("Supply the HTTP API origin for this source.")
}

fn serve_challenge(message: &str) -> Result<ContextChallenge> {
    ContextChallenge::try_from(exact(&json!({
        "message":message,
        "schema":{"type":"object","required":["serverOrigin"],"properties":{
            "serverOrigin":{"type":"string","format":"uri","title":"HTTP API origin",
              "description":"The permitted scheme, host and optional port of the API."}}}
    }))?)
    .map_err(|_| CARRIER)
}

pub(super) const SERVER_ORIGIN: Problem = Problem(
    "example.openapi.server-origin",
    "The supplied HTTP API origin does not match the selected server.",
);

/// A live document's call bound outside the document's origin asks for the
/// API origin in context; one outside a supplied origin is refused instead
/// ([outside]).
pub(super) fn elsewhere() -> Result<ContextChallenge> {
    serve_challenge(
        "The OpenAPI document sends this call to another origin than the one serving it. Supply the HTTP API origin to allow it.",
    )
}

/// The refusal of a call that would go to `origin`, outside the supplied
/// `serverOrigin`.
pub(super) fn outside(origin: &str) -> openbindings_invocation::InvocationError {
    SERVER_ORIGIN.detailed(&format!(
        "The request would go to {}, outside the supplied HTTP API origin.",
        authority(origin)
    ))
}

/// The origin the first server names, its variables at their defaults, as
/// the engine substitutes them. Relative servers resolve against the
/// permitted origin; the prepared request's target is checked regardless.
fn named_origin(server: &ServerDescription) -> Option<String> {
    let mut url = server.url.clone();
    if let Some(variables) = server.variables.as_ref().and_then(|v| v.members()) {
        for (name, variable) in variables {
            let default = variable.get("default")?;
            url = url.replace(&format!("{{{name}}}"), default.as_str()?);
        }
    }
    dynamic_openapi_client::uri::origin(&url).ok()
}

pub(super) fn security(
    d: &Description,
    server: &ServerDescription,
    context: Option<&Context>,
    source_origin: Option<&str>,
) -> Result<Security> {
    let explicit = server_origin(context)?;
    if source_origin.is_none() && explicit.is_none() && !server.url.contains("://") {
        return Ok(Security::Missing(origin_challenge()?));
    }
    // A live document cannot choose where a call goes: every request stays
    // on the document's origin unless context names the API origin.
    let destination = explicit
        .or(source_origin)
        .map(dynamic_openapi_client::uri::origin)
        .transpose()
        .map_err(|_| PROFILE)?;
    if let (Some(allowed), Some(target)) = (&destination, named_origin(server))
        && allowed != &target
    {
        return if explicit.is_some() {
            Ok(Security::Outside(target))
        } else {
            elsewhere().map(Security::Missing)
        };
    }
    if d.security.is_empty() {
        return Ok(Security::Ready {
            choice: None,
            credentials: Vec::new(),
            destination,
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
        // Credentials are scoped to the permitted origin, or to the origin an
        // embedded document's server names; the engine checks it at dispatch.
        let Some(allowed) = destination.clone().or_else(|| named_origin(server)) else {
            return Ok(Security::Missing(origin_challenge()?));
        };
        let mut credentials = Vec::new();
        for req in &alt.requirements {
            let value = secret(&req.name).ok_or(PROFILE)?;
            let credential = match &req.scheme {
                SecurityScheme::ApiKey { .. } => Credential::api_key(value, vec![allowed.clone()]),
                _ => Credential::bearer(value, vec![allowed.clone()]),
            };
            credentials.push((req.name.clone(), credential));
        }
        return Ok(Security::Ready {
            choice: Some(index),
            credentials,
            destination,
        });
    }
    // Alternatives are oneOf branches, each with a title a person can choose
    // by (interfaces/context README). Titles that would repeat name schemes.
    let mut branches = Vec::new();
    let mut bytes = 0usize;
    for (_, alt) in alternatives() {
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for req in &alt.requirements {
            // Two members of one kind in an alternative are told apart by
            // their scheme names.
            let repeated = alt
                .requirements
                .iter()
                .filter(|r| kind_of(r) == kind_of(req))
                .count()
                > 1;
            let title = if repeated {
                format!("{} ({})", kind_of(req), req.name)
            } else {
                kind_of(req).to_owned()
            };
            // A small artifact can refer to a large shared declaration many times.
            // Bound challenge expansion before cloning descriptions or scope maps.
            bytes = bytes
                .saturating_add(req.declaration.target.raw().len().max(256))
                .saturating_add(req.name.len().saturating_mul(3))
                .saturating_add(req.scopes.iter().map(String::len).sum());
            if bytes > MAX_BYTES {
                return Err(CARRIER);
            }
            required.push(req.name.as_str());
            properties.insert(&req.name, property(req, title));
        }
        branches.push((title(alt), required, properties));
    }
    if branches.is_empty() {
        return Err(PROFILE);
    }
    let titles = branches.iter().map(|b| b.0.clone()).collect::<Vec<_>>();
    let mut branches = branches
        .into_iter()
        .map(|(title, required, properties)| {
            let title = if titles.iter().filter(|t| **t == title).count() > 1 {
                format!("{title} ({})", required.join(", "))
            } else {
                title
            };
            json!({"title":title,"type":"object","properties":properties,"required":required})
        })
        .collect::<Vec<_>>();
    let schema = if branches.len() == 1 {
        branches.pop().ok_or(PROFILE)?
    } else {
        json!({"oneOf":branches})
    };
    let challenge = ContextChallenge::try_from(exact(
        &json!({"message":"The HTTP API requires credentials.", "schema":schema}),
    )?)
    .map_err(|_| CARRIER)?;
    Ok(Security::Missing(challenge))
}
