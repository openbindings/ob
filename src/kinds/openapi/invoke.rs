use super::{
    context::{self, Security},
    http::{Attempt, ContentType, DEADLINES_IN_WORDS, Gap, Transport, excerpt, gap, limit},
    projection::{self, InputShape},
    source::{LoadError, Read},
    *,
};
use dynamic_openapi_client::{
    Document, Operation, Outcome, RequestBuilder,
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

/// What `doc` lacks when it has no operation at `path` and `method`:
/// `has no path /x`, or `has no POST operation at /x`. None when it has
/// the operation, or when the engine could not read that path item.
pub(super) fn absent(doc: &Document, path: &str, method: Method) -> Option<String> {
    use dynamic_openapi_client::diagnostics::Code;
    let verb = method.as_str().to_ascii_uppercase();
    match doc.operation(path, method) {
        Err(e) if e.code() == Code::MissingOperation => Some(
            if doc
                .root()
                .get("paths")
                .and_then(|paths| paths.get(path))
                .is_some()
            {
                format!("has no {verb} operation at {path}")
            } else {
                format!("has no path {path}")
            },
        ),
        _ => None,
    }
}

impl From<LoadError> for InvocationError {
    fn from(e: LoadError) -> Self {
        match e {
            LoadError::Invalid(p) => p.invocation(),
            LoadError::Operational(p, message) => p.detailed(&message),
            LoadError::Challenge(c) => Self::challenge(c),
        }
    }
}

/// The codes of a failed document read, which a later read may not repeat.
const UNREAD: [&str; 3] = [HTTP.0, ACQUISITION.0, REDIRECTED.0];

/// A failure of this kind before the operation request was sent, as
/// Binding Invoker's `ERR_REFUSED` with the same message: the call had no
/// effect. An unreachable host keeps its own code, which says as much;
/// other codes pass unchanged.
fn unsent(e: InvocationError) -> InvocationError {
    if !e.code().starts_with("example.openapi.") || e.code() == UNREACHABLE.0 {
        return e;
    }
    let data = e.data().cloned();
    InvocationError::new(REFUSED, data).unwrap_or(e)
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
        let op = match src.doc.operation(&path, method.clone()) {
            Ok(op) => op,
            Err(_) => {
                return Err(absent(&src.doc, &path, method).map_or_else(
                    || TARGET.invocation(),
                    |what| TARGET.detailed(&format!("The OpenAPI document {what}.")),
                ));
            }
        };
        let d = projection::describe(&op).map_err(Problem::invocation)?;
        let servers = op.servers().map_err(|_| PROFILE.invocation())?;
        let server = servers.first().ok_or_else(|| PROFILE.invocation())?;
        let security = context::security(&d, server, req.context.as_ref(), src.origin.as_deref())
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
                Ok((_, _, Security::Outside(origin))) => Err(unsent(context::outside(&origin))),
                Err(error) => match error.context_required() {
                    Some(c) => Ok(Some(c)),
                    // The call reads the document again, so a failed read
                    // predicts nothing about it.
                    None if UNREAD.contains(&error.code()) => Err(error),
                    None => Err(unsent(error)),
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
            let attempt = Attempt::default();
            let (prepared, credentialed) =
                self.ready(&req, &mut io, &attempt).await.map_err(unsent)?;
            if control.is_cancelled() {
                return Err(InvocationError::cancelled());
            }
            let at = authority(prepared.target());
            let outcome = self
                .0
                .send(&prepared, attempt.0.clone())
                .await
                .map_err(|_| {
                    coded(
                        REFUSED,
                        &format!(
                            "The HTTP client could not start, so the request to {at} was not sent."
                        ),
                    )
                })?;
            let withheld = withheld(&req, &prepared);
            let withheld = withheld.iter().map(String::as_str).collect::<Vec<_>>();
            if let Some(value) = decode(&prepared, &outcome, &withheld, credentialed)? {
                io.send(value).await?;
            }
            Ok(())
        })
    }
}

impl<T: Transport> OpenApi<T> {
    /// The operation request, ready to send: everything before it is sent,
    /// and whether it carries credentials.
    async fn ready(
        &self,
        req: &BindingRequest,
        io: &mut ProviderIo,
        attempt: &Attempt,
    ) -> Invoke<(PreparedRequest, bool)> {
        let (op, d, security) = self.resolve(req, Read::Take).await?;
        let mut request = op.request().server(0).cancellation(attempt.0.clone());
        let mut credentialed = false;
        let destination = match security {
            Security::Missing(c) => return Err(InvocationError::challenge(c)),
            Security::Outside(origin) => return Err(context::outside(&origin)),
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
                    credentialed = true;
                }
                destination
            }
        };
        let input = io.next().await;
        if input.is_some() && io.next().await.is_some() {
            return Err(
                INPUT.detailed("The operation takes one input value, and a second one arrived.")
            );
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
            return Err(if explicit {
                context::outside(prepared.target())
            } else {
                context::elsewhere().map_or_else(Problem::invocation, InvocationError::challenge)
            });
        }
        Ok((prepared, credentialed))
    }
}

/// What a message about the response must never repeat: every string the
/// context holds, credentials included, and each query value sent.
fn withheld(req: &BindingRequest, prepared: &PreparedRequest) -> Vec<String> {
    let mut values = req
        .context
        .as_ref()
        .and_then(|c| c.value().value().view().members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.value.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if let Ok(url) = reqwest::Url::parse(prepared.target()) {
        values.extend(url.query_pairs().map(|(_, v)| v.into_owned()));
    }
    values
}

/// An object or array for a parameter whose schema's `type` allows neither:
/// its style would flatten it into a value the API never declared, such as
/// `id,t_1` for `{"id":"t_1"}`. The types allowed and what was given.
fn flattened(
    p: &dynamic_openapi_client::inspect::Parameter,
    v: &Value,
) -> Option<(String, &'static str)> {
    let (given, structure) = if v.members().is_some() {
        ("an object", "object")
    } else if v.elements().is_some() {
        ("an array", "array")
    } else {
        return None;
    };
    let schema = p.schema_description()?;
    let ty = schema.value.get("type")?;
    let types = match ty.as_str() {
        Some(t) => vec![t.to_owned()],
        None => ty
            .elements()?
            .map(|t| t.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
    };
    let word = |t: &str| match t {
        "string" => Some("a string"),
        "number" => Some("a number"),
        "integer" => Some("an integer"),
        "boolean" => Some("a boolean"),
        "null" => Some("null"),
        _ => None,
    };
    if types.is_empty() || types.iter().any(|t| t == structure) {
        return None;
    }
    let allowed = types
        .iter()
        .map(|t| word(t))
        .collect::<Option<Vec<_>>>()?
        .join(" or ");
    Some((allowed, given))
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
            if let Some((allowed, given)) = flattened(p, v) {
                return Err(INPUT.detailed(&format!(
                    "The operation takes its one parameter, {}, as the input itself: {allowed}, not {given}.",
                    p.name()
                )));
            }
            req = req.parameter_exact(p.location(), p.name(), v);
        }
        (InputShape::Path, None) => return Err(missing(d.parameters[0].name())),
        (InputShape::Fields, v) => {
            let members = match v {
                Some(v) => Some(v.members().ok_or_else(|| {
                    INPUT.detailed(if media.is_some() {
                        "The input must be an object of the operation's parameters and its body."
                    } else {
                        "The input must be an object of the operation's parameters."
                    })
                })?),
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
                if let Some((allowed, given)) = flattened(p, &value) {
                    return Err(INPUT.detailed(&format!(
                        "The parameter {name} takes {allowed}, not {given}."
                    )));
                }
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
        let media = &media
            .ok_or_else(|| INPUT.detailed("The operation takes no request body."))?
            .media_type;
        req = req.media(media);
        req = if projection::text_media(media) {
            let text = body.as_str().ok_or_else(|| {
                INPUT.detailed("The request body is text/plain, so it must be a string.")
            })?;
            req.raw_body(text.as_bytes())
        } else if projection::form_media(media) {
            let fields = body.members().ok_or_else(|| {
                INPUT.detailed("The request body is a form, so it must be an object of its fields.")
            })?;
            req.form_fields(fields.map(|(name, value)| FormField::exact(name, value)))
        } else {
            req.json_exact(&body)
        };
    }
    req.prepare().map_err(|_| {
        INPUT.detailed("The input cannot be encoded as the operation's parameters and body.")
    })
}

/// A complete response the operation does not declare: a status it does
/// not declare, or a body under a status it declares without content.
pub(super) const STATUS: Problem = Problem(
    "example.openapi.status",
    "The API returned a response the operation does not declare.",
);
const MEDIA: Problem = Problem(
    "example.openapi.media",
    "The response content type is not a declared media type this implementation can decode.",
);
/// A body where the operation declares none for the status: status trouble,
/// like an undeclared status, since the response is not one it declares.
const UNDECLARED_BODY: Problem = Problem(STATUS.0, "The response has an undeclared body.");

/// Who answered, and how, for a status the operation cannot take as
/// declared. A 401 or 403 is the API turning down the credentials, or
/// asking for some when the call carried none.
fn answered(at: &str, status: u16, credentialed: bool) -> Option<String> {
    match (status, credentialed) {
        (401 | 403, true) => Some(format!("{at} rejected the credentials (HTTP {status})")),
        (401 | 403, false) => Some(format!(
            "{at} asked for credentials the call did not carry (HTTP {status})"
        )),
        _ => None,
    }
}

fn decode(
    req: &PreparedRequest,
    outcome: &Outcome,
    withheld: &[&str],
    credentialed: bool,
) -> Invoke<Option<JsonValue>> {
    let at = authority(req.target());
    let status = outcome.status();
    let response = || {
        format!(
            "The response from {at} (HTTP {})",
            status.unwrap_or_default()
        )
    };
    if let Some(gap) = gap(outcome) {
        let message = match gap {
            Gap::NotSent => format!(
                "The HTTP transport cannot send the request to {at} exactly as prepared, so it was not sent."
            ),
            Gap::NoConnection => format!("{CONNECT} {at}, so the request was not sent."),
            Gap::Timeout => format!("{at} did not answer in time: {DEADLINES_IN_WORDS}."),
            Gap::Failed => format!("The exchange with {at} failed before a response arrived."),
            Gap::TooLarge => format!("{} exceeds the 4 MiB limit.", response()),
            Gap::Incomplete => format!("{} arrived incomplete.", response()),
            Gap::Coding => format!(
                "{} has a content coding, which this kind does not decode.",
                response()
            ),
        };
        return Err(match gap {
            Gap::NoConnection => UNREACHABLE.detailed(&message),
            _ if !gap.sent() => coded(REFUSED, &message),
            Gap::TooLarge => RESPONSE_TOO_LARGE.detailed(&message),
            _ => HTTP.detailed(&message),
        });
    }
    let status = status.ok_or_else(|| HTTP.invocation())?;
    let problem = || {
        excerpt(outcome, withheld)
            .map(|words| format!(": {words}"))
            .unwrap_or_default()
    };
    let credentials = answered(&at, status, credentialed);
    let Some((_, decl)) = req.response_declaration(status) else {
        return Err(if (300..400).contains(&status) {
            REDIRECTED.detailed(&format!(
                "{at} redirected the call (HTTP {status}), and this kind does not follow redirects."
            ))
        } else {
            let problem = problem();
            STATUS.detailed(&match credentials {
                Some(who) => format!("{who}, a status the operation does not declare{problem}."),
                None => format!(
                    "{at} answered HTTP {status}, which the operation does not declare{problem}."
                ),
            })
        });
    };
    decoded(outcome, &decl).map_err(|p| {
        let response = response();
        let length = outcome.raw().map_or(0, <[u8]>::len);
        let ty = ContentType::of(outcome);
        let message = match p {
            MEDIA if matches!(ty, ContentType::Several) => format!("{response} has {ty}."),
            MEDIA => format!(
                "{response} has {ty}, which the operation does not declare for that status."
            ),
            MALFORMED => format!(
                "{response} is not well-formed for its {ty} ({length} {}).",
                if length == 1 { "byte" } else { "bytes" }
            ),
            UNDECLARED_BODY => {
                let problem = problem();
                match &credentials {
                    Some(who) => {
                        format!("{who}, with a body the operation does not declare{problem}.")
                    }
                    None => format!(
                        "{response} has a body, and the operation declares none for that status{problem}."
                    ),
                }
            }
            RESPONSE_TOO_LARGE => format!("{response} exceeds the 4 MiB limit."),
            RESPONSE_TOO_DEEP => format!("{response} nests values more than 64 levels deep."),
            p => format!("{response}: {}", p.1),
        };
        p.detailed(&message)
    })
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
        return if raw.is_empty() {
            Ok(None)
        } else {
            Err(UNDECLARED_BODY)
        };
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
