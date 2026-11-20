use super::{
    context::{self, Security},
    http::{Attempt, Transport, complete, limit},
    projection::{self, InputShape},
    source::{LoadError, Read},
    *,
};
use dynamic_openapi_client::{
    Operation, Outcome, RequestBuilder,
    exact::Value,
    form::FormField,
    inspect::{EffectiveOperationDescription as Description, Method},
    transport::PreparedRequest,
};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, InvocationError,
    ProviderIo,
};

type Invoke<T> = std::result::Result<T, InvocationError>;

pub(super) fn address(data: Option<&JsonValue>) -> Result<(&str, Method)> {
    let data = data.ok_or(TARGET)?;
    if data.view().members().is_none_or(|m| m.len() != 1) {
        return Err(TARGET);
    }
    let target = data
        .get("target")
        .and_then(|v| v.as_str())
        .and_then(|s| s.strip_prefix("#/paths/"))
        .ok_or(TARGET)?;
    let (path, method) = target.split_once('/').ok_or(TARGET)?;
    if !path.starts_with("~1")
        || !matches!(
            method,
            "get" | "put" | "post" | "delete" | "patch" | "options" | "trace" | "head"
        )
    {
        return Err(TARGET);
    }
    let pointer = format!("/{path}");
    pointer
        .parse::<openbindings::Pointer>()
        .map_err(|_| TARGET)?;
    Ok((path, Method::parse(method).ok_or(TARGET)?))
}

impl From<LoadError> for InvocationError {
    fn from(e: LoadError) -> Self {
        match e {
            LoadError::Invalid(p) | LoadError::Operational(p) => p.invocation(),
            LoadError::Challenge(c) => Self::challenge(c),
        }
    }
}

impl<T: Transport> OpenApi<T> {
    async fn resolve(
        &self,
        req: &BindingRequest,
        read: Read,
    ) -> Invoke<(Operation, Description, Security)> {
        let b = req
            .interface
            .binding(&req.binding)
            .ok_or_else(InvocationError::binding_not_found)?;
        let data = b.data();
        let (path, method) = address(data.as_ref()).map_err(Problem::invocation)?;
        let path = path.replace("~1", "/").replace("~0", "~");
        let s = b.source();
        let base = context::server_origin(req.context.as_ref()).map_err(Problem::invocation)?;
        let src = self
            .load(s.kind(), s.data(), req.context.as_ref(), base, read)
            .await?;
        let op = src
            .doc
            .operation(&path, method)
            .map_err(|_| TARGET.invocation())?;
        let d = projection::describe(&op).map_err(Problem::invocation)?;
        let security = context::security(&d, req.context.as_ref(), src.origin.as_deref())
            .map_err(Problem::invocation)?;
        Ok((op, d, security))
    }
}

impl<T: Transport> BindingInvoker for OpenApi<T> {
    type Invoke<'a>
        = Job<'a, Invoke<()>>
    where
        T: 'a;
    type Preflight<'a>
        = Job<'a, Invoke<Option<ContextChallenge>>>
    where
        T: 'a;
    fn handle_preflight(&self, req: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        Box::pin(async move {
            match self.resolve(&req, Read::Keep).await {
                Ok((_, _, Security::Missing(c))) => Ok(Some(c)),
                Ok((_, _, Security::Ready { .. })) => Ok(None),
                Err(error) => match error.context_required() {
                    Some(c) => Ok(Some(c)),
                    None => Err(error),
                },
            }
        })
    }
    fn handle_invoke(
        &self,
        req: BindingRequest,
        mut io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let (op, d, security) = self.resolve(&req, Read::Take).await?;
            let attempt = Attempt::default();
            let mut request = op.request().server(0).cancellation(attempt.0.clone());
            let destination = match security {
                Security::Missing(c) => return Err(InvocationError::challenge(c)),
                Security::Ready {
                    choice,
                    credentials,
                    destination,
                } => {
                    if let Some(i) = choice {
                        request = request.security(i);
                    }
                    for (scheme, value) in credentials {
                        request = request.credential(scheme, value);
                    }
                    destination
                }
            };
            let input = io.next().await;
            if input.is_some() && io.next().await.is_some() {
                return Err(INPUT.invocation());
            }
            let prepared = prepare(request, &d, input.as_ref())?;
            // The prepared target is where the request goes, whatever form the
            // server took. Check it against the permitted origin before sending.
            if let Some(allowed) = destination
                && dynamic_openapi_client::uri::origin(prepared.target()).ok() != Some(allowed)
            {
                let explicit = context::server_origin(req.context.as_ref())
                    .map_err(Problem::invocation)?
                    .is_some();
                return Err(match context::elsewhere(explicit) {
                    Ok(c) => InvocationError::challenge(c),
                    Err(p) => p.invocation(),
                });
            }
            if control.is_cancelled() {
                return Err(InvocationError::cancelled());
            }
            let outcome = self
                .0
                .send(&prepared, attempt.0.clone())
                .await
                .map_err(Problem::invocation)?;
            if let Some(value) = decode(&prepared, &outcome)? {
                io.send(value).await?;
            }
            Ok(())
        })
    }
}

fn prepare(
    mut req: RequestBuilder,
    d: &Description,
    json: Option<&JsonValue>,
) -> Invoke<PreparedRequest> {
    let v = json
        .map(|v| Value::parse(v.bytes(), engine_limits()).map_err(|_| INPUT))
        .transpose()
        .map_err(Problem::invocation)?;
    let media = projection::request_media(d).map_err(Problem::invocation)?;
    let missing_body = || INPUT.detailed("The input lacks the required request body.");
    let missing =
        |name: &str| INPUT.detailed(&format!("The input lacks the required parameter {name}."));
    let body_required = d.request_body.as_ref().is_some_and(|b| b.required);
    let mut body = None;
    // A User-Agent header parameter the input supplies is the API's own.
    let mut own_agent = false;
    match (projection::shape(d), v.as_ref()) {
        (InputShape::Body, None) if body_required => return Err(missing_body()),
        (InputShape::Body, value) => body = value.cloned(),
        (InputShape::Path, Some(v)) => {
            let p = &d.parameters[0];
            req = req.parameter_exact(p.location(), p.name(), v);
        }
        (InputShape::Path, None) => return Err(missing(d.parameters[0].name())),
        (InputShape::Fields, v) => {
            let members = match v {
                Some(v) => Some(v.members().ok_or_else(|| INPUT.invocation())?),
                None => None,
            };
            let mut given = Vec::new();
            for (name, value) in members.into_iter().flatten() {
                given.push(name);
                if name == "body" && media.is_some() {
                    body = Some(value);
                    continue;
                }
                let p = d
                    .parameters
                    .iter()
                    .find(|p| p.name() == name)
                    .ok_or_else(|| {
                        INPUT.detailed(&format!(
                            "The operation has no parameter or body named {name}."
                        ))
                    })?;
                own_agent |= p.location() == dynamic_openapi_client::ParameterLocation::Header
                    && name.eq_ignore_ascii_case("user-agent");
                req = req.parameter_exact(p.location(), name, &value);
            }
            if let Some(p) = d
                .parameters
                .iter()
                .find(|p| p.required() && !given.contains(&p.name()))
            {
                return Err(missing(p.name()));
            }
            if body_required && body.is_none() {
                return Err(missing_body());
            }
        }
    }
    if let Some(accept) = projection::accept(d) {
        req = req.header(dynamic_openapi_client::Header::new("Accept", accept));
    }
    if !own_agent {
        req = req.header(dynamic_openapi_client::Header::new("User-Agent", AGENT));
    }
    if let Some(body) = body {
        let media = &media.ok_or_else(|| INPUT.invocation())?.media_type;
        req = req.media(media);
        req = if projection::text_media(media) {
            req.raw_body(body.as_str().ok_or_else(|| INPUT.invocation())?.as_bytes())
        } else if projection::form_media(media) {
            let fields = body.members().ok_or_else(|| INPUT.invocation())?;
            req.form_fields(fields.map(|(name, value)| FormField::exact(name, value)))
        } else {
            req.json_exact(&body)
        };
    }
    req.prepare().map_err(|_| INPUT.invocation())
}

const STATUS: Problem = Problem(
    "example.openapi.status",
    "The API returned an undeclared HTTP status.",
);
const MEDIA: Problem = Problem(
    "example.openapi.media",
    "The response content type is not a declared media type this implementation can decode.",
);

fn decode(req: &PreparedRequest, outcome: &Outcome) -> Invoke<Option<JsonValue>> {
    complete(outcome, RESPONSE_TOO_LARGE).map_err(Problem::invocation)?;
    let status = outcome.status().ok_or_else(|| HTTP.invocation())?;
    let Some((_, decl)) = req.response_declaration(status) else {
        return Err(if (300..400).contains(&status) {
            REDIRECTED.detailed(&format!(
                "The API redirected the call (HTTP {status}), and this kind does not follow redirects."
            ))
        } else {
            STATUS.detailed(&format!(
                "The API returned HTTP status {status}, which the operation does not declare."
            ))
        });
    };
    decoded(outcome, &decl).map_err(Problem::invocation)
}

fn decoded(
    outcome: &Outcome,
    decl: &dynamic_openapi_client::exact::Value,
) -> Result<Option<JsonValue>> {
    let raw = outcome.raw().ok_or(HTTP)?;
    let Some(content) = decl
        .get("content")
        .filter(|c| c.members().is_some_and(|m| m.len() > 0))
    else {
        return if raw.is_empty() { Ok(None) } else { Err(HTTP) };
    };
    let mut types = outcome
        .headers()
        .into_iter()
        .flatten()
        .filter(|h| h.name().eq_ignore_ascii_case("content-type"));
    let ty = types
        .next()
        .and_then(|h| std::str::from_utf8(h.value()).ok())
        .and_then(projection::media_essence)
        .ok_or(MEDIA)?;
    let declared = content.members().into_iter().flatten().any(|(key, _)| {
        projection::media_essence(key).is_some_and(|key| key.eq_ignore_ascii_case(ty))
    });
    if types.next().is_some() || !declared {
        return Err(MEDIA);
    }
    if projection::text_media(ty) {
        return exact(&std::str::from_utf8(raw).map_err(|_| MALFORMED)?).map(Some);
    }
    let json = outcome.body_json().map_err(|e| {
        use dynamic_openapi_client::diagnostics::Code;
        let other = match e.code() {
            Code::InvalidJson
            | Code::InvalidUtf8
            | Code::DuplicateMember
            | Code::UnsupportedString
            | Code::EmptyBody => MALFORMED,
            Code::InvalidMedia | Code::UnsupportedMedia => MEDIA,
            _ => HTTP,
        };
        limit(&e, RESPONSE_TOO_LARGE, RESPONSE_TOO_DEEP, other)
    })?;
    JsonValue::parse(json.raw())
        .map(Some)
        .map_err(|_| MALFORMED)
}
