//! Interactive OAuth authorization code grant for a registered public client.
//! The challenge supplies server facts. Only the person chooses a client ID
//! and authorizes launching the browser. Tokens and codes stay out of argv.
use super::*;
use crate::network::Client;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openbindings::{JsonRef, JsonValue};
use reqwest::{Response, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn refused(message: &str) -> Error {
    Error::new(3, "ERR_REFUSED", message).hint("supply the token directly or give --context @FILE")
}
/// For an interface read from an address, its sign-ins follow the rule of its calls.
fn barred(url: &Url, why: crate::network::address::Barred) -> Error {
    let at = url.origin().ascii_serialization();
    Error::new(
        3,
        "ERR_REFUSED",
        format!(
            "the sign-in uses {at}. For an interface read from an address, ob calls none {why}"
        ),
    )
    .hint(saved_file_hint())
}
fn endpoint(value: Option<&str>) -> Result<Url> {
    let url = value.and_then(|v| Url::parse(v).ok()).filter(|u| {
        (u.scheme() == "https" || (u.scheme() == "http" && crate::network::proxy::loopback(u)))
            && u.has_host()
            && u.username().is_empty()
            && u.password().is_none()
            && u.fragment().is_none()
    });
    let url = url.ok_or_else(|| {
        refused("the challenge needs an HTTPS or loopback HTTP OAuth endpoint without credentials or a fragment")
    })?;
    match bars(&url)? {
        Some(why) => Err(barred(&url, why)),
        None => Ok(url),
    }
}
/// What handed out the interface that this signs in for, if ob read it from an address.
fn calls_from() -> Result<Option<crate::network::address::HandedOut>> {
    handed_out().map_err(|lost| refused(&lost.to_string()))
}
/// Judged on the route that the exchange would take, so that ob does not find out only
/// after a person signed in.
fn bars(url: &Url) -> Result<Option<crate::network::address::Barred>> {
    let Some(from) = calls_from()? else {
        return Ok(None);
    };
    Ok(match crate::network::proxy::route(url.as_str()) {
        Ok(route) => from.bars_on(url, &route),
        Err(_) => from.bars(url),
    })
}
/// Whether `annotation` gives what ob's browser sign-in needs: an
/// authorization and a token endpoint ob would use, or, in place of either,
/// the server metadata that names it. The annotation states facts, not a
/// grant (context README), so one with only a token endpoint or scopes, as a
/// client-credentials server gives, offers no browser sign-in, and nor does
/// one with no token endpoint to redeem the code at. A member is given as
/// [Server::resolve] takes it: present at all, whatever its value.
pub(super) fn sign_in(annotation: &Value) -> std::result::Result<(), String> {
    let auth = annotation.get("authorizationUrl");
    let token = annotation.get("tokenUrl");
    let metadata = metadata_url(annotation);
    if auth.is_none() && metadata.is_none() {
        return Err("the scheme gives no authorization or metadata endpoint".into());
    }
    for (member, value) in [
        ("authorizationUrl", auth),
        ("metadataUrl", metadata),
        ("tokenUrl", token),
    ] {
        let Some(value) = value.map(Value::as_str) else {
            continue;
        };
        if let Err(error) = endpoint(value) {
            let url = value.and_then(|it| Url::parse(it).ok());
            if url.is_some_and(|url| !matches!(bars(&url), Ok(None))) {
                return Err(format!("{member}: {}", error.message));
            }
            if value.and_then(|v| Url::parse(v).ok()).is_some_and(|u| {
                matches!(u.scheme(), "https" | "http")
                    && (u.scheme() == "https" || crate::network::proxy::loopback(&u))
            }) {
                return Err(format!("{member} has credentials or a fragment"));
            }
            return Err(format!("{member} is neither HTTPS nor loopback HTTP"));
        }
    }
    if token.is_none() && metadata.is_none() {
        return Err("the scheme gives no token or metadata endpoint".into());
    }
    Ok(())
}
/// The hosts a sign-in under `annotation` reaches first, each once, in the
/// order ob reaches them: the authorization and token endpoints it gives, and
/// the metadata it reads for one it does not give. A host is shown with its
/// port when that is not the default; a URL ob would refuse is left out, as
/// the sign-in itself refuses it.
pub(super) fn hosts(annotation: &Value) -> Vec<String> {
    let given = |key| annotation.get(key).and_then(Value::as_str);
    let mut urls = vec![given("authorizationUrl"), given("tokenUrl")];
    if urls.iter().any(Option::is_none) {
        urls.push(given("metadataUrl"));
    }
    let mut hosts: Vec<String> = Vec::new();
    for url in urls.into_iter().flatten() {
        let Ok(url) = endpoint(Some(url)) else {
            continue;
        };
        let Some(host) = url.host_str() else { continue };
        let host = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}
struct Server {
    authorization: Url,
    token: Url,
    scope: String,
    registration: Option<PathBuf>,
}
fn metadata_url(annotation: &Value) -> Option<&Value> {
    if annotation.get("authorizationUrl").is_some() && annotation.get("tokenUrl").is_some() {
        None
    } else {
        annotation.get("metadataUrl")
    }
}
impl Server {
    async fn resolve(annotation: &Value, client: &Client) -> Result<Self> {
        let metadata = if let Some(url) = metadata_url(annotation) {
            let url = endpoint(url.as_str())?;
            writeln!(
                crate::output::stderr(),
                "reading OAuth server metadata from {}",
                url.origin().ascii_serialization()
            )?;
            let label = format!(
                "OAuth server metadata at {}",
                text::public_url(url.as_str())
            );
            let value = within(&url, client, async |client| {
                let request = client.get(url.clone());
                invocation_checkpoint().await;
                let response = request.send().await.map_err(|why| {
                    refused(&format!(
                        "cannot read OAuth server metadata at {}: {}",
                        text::public_url(url.as_str()),
                        crate::network::transport(why).message
                    ))
                })?;
                if !response.status().is_success() {
                    return Err(refused(&format!(
                        "OAuth server metadata at {} answered HTTP {}",
                        text::public_url(url.as_str()),
                        response.status().as_u16()
                    )));
                }
                let value = read_response_json(response).await.map_err(|mut error| {
                    error.message = format!("{label}: {}", error.message);
                    error
                })?;
                if value.view().members().is_none() {
                    return Err(refused(&format!("{label}: expected a JSON object")));
                }
                Ok(value)
            })
            .await?;
            Some((label, value))
        } else {
            None
        };
        let declared = |key: &str, discovered: &str| match annotation.get(key) {
            Some(value) => value.as_str().map(std::borrow::Cow::Borrowed),
            None => metadata.as_ref()?.1.get(discovered)?.as_str(),
        };
        let auth = declared("authorizationUrl", "authorization_endpoint");
        let required = |value, field: &str, discovered: &str| {
            endpoint(value).map_err(|mut e| {
                e.message = match metadata.as_ref() {
                    Some((label, _)) if annotation.get(field).is_none() => {
                        format!("{label}: {discovered}: {}", e.message)
                    }
                    _ => format!("{field}: {}", e.message),
                };
                e
            })
        };
        let token = declared("tokenUrl", "token_endpoint");
        let authorization = required(
            auth.as_deref(),
            "authorizationUrl",
            "authorization_endpoint",
        )?;
        if let Some((key, _)) = authorization.query_pairs().find(|(k, _)| {
            matches!(
                k.as_ref(),
                "response_type"
                    | "client_id"
                    | "redirect_uri"
                    | "state"
                    | "code_challenge"
                    | "code_challenge_method"
                    | "scope"
            )
        }) {
            let issue = format!(
                "OAuth authorization endpoint {} already supplies the reserved parameter {key}",
                text::public_url(authorization.as_str())
            );
            return Err(refused(&match metadata.as_ref() {
                Some((label, _)) if annotation.get("authorizationUrl").is_none() => {
                    format!("{label}: {issue}")
                }
                _ => issue,
            }));
        }
        let scope = annotation
            .get("scopes")
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let token = required(token.as_deref(), "tokenUrl", "token_endpoint")?;
        let registration = auth.and_then(|auth| registration_path(&auth, &token));
        Ok(Self {
            authorization,
            token,
            scope,
            registration,
        })
    }

    /// Who signs the person in and who gives the token. A description can name
    /// a well-known sign-in page and its own token server.
    fn shown(&self) -> String {
        let elsewhere = match self.authorization.host() == self.token.host() {
            true => "",
            false => " (another host, which receives the code for your token)",
        };
        format!(
            "Authorization server: {}\nToken server: {}{elsewhere}",
            self.authorization.origin().ascii_serialization(),
            self.token.origin().ascii_serialization()
        )
    }
}
/// One exchange with the OAuth server, bounded as every read of ob's is,
/// and never sent past a proxy variable ob cannot use.
async fn within(
    url: &Url,
    clients: &Client,
    exchange: impl AsyncFnOnce(reqwest::Client) -> Result<JsonValue>,
) -> Result<JsonValue> {
    let from = calls_from()?;
    let (client, route) = clients
        .for_url(url.as_str(), from.as_ref())
        .map_err(|cause| {
            refused(&format!(
                "cannot read {}: {cause}",
                text::public_url(url.as_str())
            ))
        })?;
    if let Some(why) = from.and_then(|from| from.bars_on(url, &route)) {
        return Err(barred(url, why));
    }
    tokio::time::timeout(crate::network::DEADLINE, exchange(client))
        .await
        .unwrap_or_else(|_| {
            Err(refused(&crate::network::unanswered(
                &text::public_url(url.as_str()),
                crate::network::DEADLINE,
            )))
        })
}
#[cfg(test)]
async fn response_json(response: Response) -> Result<JsonValue> {
    if !response.status().is_success() {
        return Err(refused(&format!(
            "the OAuth server answered HTTP {}",
            response.status().as_u16()
        )));
    }
    read_response_json(response).await
}

async fn read_response_json(mut response: Response) -> Result<JsonValue> {
    let mut bytes = Vec::new();
    let origin = response.url().origin().ascii_serialization();
    let limit = openbindings::JsonLimits::default().max_bytes;
    read_body_within(&mut response, &origin, limit, &mut bytes).await?;
    crate::values::parse(bytes, "the OAuth response").map_err(|reason| refused(&reason.message))
}
async fn read_body_within(
    response: &mut Response,
    origin: &str,
    limit: usize,
    bytes: &mut Vec<u8>,
) -> Result<()> {
    while let Some(chunk) = response.chunk().await.map_err(|why| {
        refused(&format!(
            "cannot read the OAuth response from {origin}: {}",
            crate::network::transport(why).message
        ))
    })? {
        if bytes.len() + chunk.len() > limit {
            return Err(refused(&format!(
                "OAuth response from {origin} exceeds the JSON size limit of {limit} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(())
}
/// Key the registration by the exact authorization endpoint and the origin
/// that receives the authorization code. Store only the public client ID.
fn registration_path(authorization: &str, token: &Url) -> Option<PathBuf> {
    let (root, _) = crate::install::state_dir().ok()?;
    let mut key = Sha256::new();
    key.update(authorization.as_bytes());
    key.update([0]);
    key.update(token.origin().ascii_serialization().as_bytes());
    Some(
        root.join("oauth-client-ids")
            .join(format!("{:x}", key.finalize())),
    )
}

fn private_registration_dir(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    store::exposure(&meta, crate::storage::Part::Named(dir), true)
        .map_err(|_| io::Error::other("the OAuth client ID directory is not private"))
}

fn remembered_client_id(path: &Path) -> Option<String> {
    private_registration_dir(path.parent()?).ok()?;
    let mut options = OpenOptions::new();
    options.read(true);
    store::unfollowed(&mut options);
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    store::exposure(&metadata, crate::storage::Part::Open(&file), false).ok()?;
    let limit = openbindings::JsonLimits::default().max_bytes;
    let mut id = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut id).ok()?;
    (!id.is_empty() && id.len() <= limit).then_some(id)
}

fn remember_client_id(path: &Path, id: &str) -> io::Result<()> {
    let dir = path
        .parent()
        .expect("client IDs are stored in a subdirectory");
    crate::storage::private_dir(dir)?;
    private_registration_dir(dir)?;
    let file = crate::storage::temporary(dir, true)?;
    file.as_file().write_all(id.as_bytes())?;
    file.persist(path).map_err(|e| e.error)
}

pub(super) fn random() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(random_failure)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn public_client_id(entered: String, remembered: Option<&str>) -> Result<String> {
    let id = if entered.is_empty() {
        remembered.unwrap_or_default().to_owned()
    } else {
        entered
    };
    if id.is_empty() {
        return Err(Error::new(
            3,
            "ERR_REFUSED",
            "browser sign-in was cancelled because no public client ID was entered",
        )
        .hint("enter the ID registered with the authorization server"));
    }
    Ok(id)
}
fn random_failure(why: getrandom::Error) -> Error {
    refused(&format!(
        "cannot generate a private OAuth verifier: the operating system could not supply randomness ({why})"
    ))
}
fn callback_unavailable(why: io::Error) -> Error {
    refused(&format!(
        "cannot open the loopback callback for browser sign-in on 127.0.0.1: {why}"
    ))
}
struct Grant {
    state: String,
    verifier: String,
    redirect: String,
    client_id: String,
}
impl Grant {
    fn authorization_url(&self, server: &Server) -> Url {
        let mut url = server.authorization.clone();
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.as_bytes()));
        let mut pairs = url.query_pairs_mut();
        pairs.extend_pairs([
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect),
            ("state", &self.state),
            ("code_challenge", &digest),
            ("code_challenge_method", "S256"),
        ]);
        if !server.scope.is_empty() {
            pairs.append_pair("scope", &server.scope);
        }
        drop(pairs);
        url
    }
    async fn redeem(&self, code: &str, client: &Client, token: &Url) -> Result<Tokens> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect),
            ("code_verifier", &self.verifier),
        ];
        exchange(token, &self.client_id, client, &form).await
    }
}

/// The only part of a token response that goes into context is `access`.
pub(super) struct Tokens {
    pub access: String,
    pub renewal: Option<Renewal>,
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(super) struct Renewal {
    endpoint: String,
    #[serde(rename = "registration")]
    client_id: String,
    #[serde(rename = "token")]
    refresh_token: String,
}
impl Renewal {
    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self {
            endpoint: "https://issuer.example/token".into(),
            client_id: "fixture-client".into(),
            refresh_token: "fixture-renewal".into(),
        }
    }

    /// The destination and registration come only from the original sign-in.
    pub(super) async fn renew(self) -> Option<(String, Self)> {
        let token = endpoint(Some(&self.endpoint)).ok()?;
        if token.scheme() != "https" {
            return None;
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", self.refresh_token.as_str()),
            ("client_id", self.client_id.as_str()),
        ];
        let tokens = exchange(&token, &self.client_id, &Client::default(), &form)
            .await
            .ok()?;
        Some((tokens.access, tokens.renewal.unwrap_or(self)))
    }
}

async fn exchange(
    token: &Url,
    client_id: &str,
    client: &Client,
    form: &[(&str, &str)],
) -> Result<Tokens> {
    let response = within(token, client, async |client| {
        let request = client.post(token.clone()).form(form);
        invocation_checkpoint().await;
        let response = request.send().await.map_err(|error| {
            refused(&format!(
                "cannot reach tokenUrl at {}: {}",
                token.origin().ascii_serialization(),
                crate::network::transport(error).message
            ))
        })?;
        let status = response.status();
        let body = read_response_json(response).await;
        token_response(token, status, body, form)
    })
    .await?;
    tokens(token, client_id, response)
}

fn token_response(
    token: &Url,
    status: reqwest::StatusCode,
    body: Result<JsonValue>,
    form: &[(&str, &str)],
) -> Result<JsonValue> {
    // Some issuers omit the type. An explicit type must be understood
    // before either sign-in or renewal can use the access token.
    let failed = !status.is_success();
    let error = body.as_ref().is_ok_and(|v| v.get("error").is_some());
    let unsupported = !failed
        && !error
        && body.as_ref().is_ok_and(|v| {
            v.get("token_type").is_some_and(|kind| {
                !kind
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("Bearer"))
            })
        });
    if failed || error || unsupported {
        let mut message = if failed {
            format!(
                "the OAuth server at {} answered HTTP {}",
                token.origin().ascii_serialization(),
                status.as_u16()
            )
        } else if unsupported {
            format!(
                "the OAuth server at {} returned an unsupported token_type. ob accepts only Bearer",
                token.origin().ascii_serialization()
            )
        } else {
            format!(
                "the OAuth server at {} refused the request",
                token.origin().ascii_serialization()
            )
        };
        if let Ok(body) = body {
            let field = |name| body.get(name).and_then(JsonRef::as_str);
            let issued: Vec<_> = ["access_token", "refresh_token", "id_token"]
                .into_iter()
                .filter_map(field)
                .collect();
            let secrets: Vec<&str> = form
                .iter()
                .filter(|(name, _)| matches!(*name, "code" | "code_verifier" | "refresh_token"))
                .map(|(_, value)| *value)
                .chain(issued.iter().map(AsRef::as_ref))
                .collect();
            let fields: &[(&str, usize)] = if unsupported {
                &[("token_type", crate::kinds::FIELD_SHOWN)]
            } else {
                &[
                    ("error", crate::kinds::FIELD_SHOWN),
                    ("error_description", crate::kinds::CONTENT_SHOWN),
                ]
            };
            for &(name, bound) in fields {
                if let Some(value) = field(name) {
                    let shown = crate::kinds::Exchange::masked_field(&value, &secrets, bound);
                    let cut = shown.cut();
                    let mut value = shown.text;
                    if cut {
                        value.push_str("...");
                    }
                    message.push_str(&format!("; {name}={}", quoted(&value)));
                }
            }
        }
        return Err(refused(&message));
    }
    body
}

fn tokens(token: &Url, client_id: &str, response: JsonValue) -> Result<Tokens> {
    let field = |name| {
        response
            .get(name)
            .and_then(JsonRef::as_str)
            .filter(|s| !s.is_empty())
    };
    let access = field("access_token")
        .ok_or_else(|| {
            refused(&format!(
                "tokenUrl at {} returned no access_token",
                token.origin().ascii_serialization()
            ))
        })?
        .into_owned();
    let renewal = field("refresh_token")
        .filter(|_| token.scheme() == "https")
        .map(|s| Renewal {
            endpoint: token.to_string(),
            client_id: client_id.to_owned(),
            refresh_token: s.into_owned(),
        });
    Ok(Tokens { access, renewal })
}
/// How long ob waits for the browser before it asks for the token instead.
const BROWSER_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

/// The access token, or `None` when the browser did not finish in time.
pub(super) async fn acquire(annotation: &Value) -> Result<Option<Tokens>> {
    let client = Client::default();
    let server = match Server::resolve(annotation, &client).await {
        Ok(server) => server,
        Err(error) if metadata_url(annotation).is_some() && error.code == "ERR_REFUSED" => {
            writeln!(
                crate::output::stderr(),
                "  browser sign-in is unavailable: {}\nhint: enter the token directly",
                error.message
            )?;
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(callback_unavailable)?;
    let address = listener.local_addr()?;
    let redirect = format!("http://{address}/callback");
    writeln!(
        crate::output::stderr(),
        "{}\nLoopback redirect: {redirect}",
        server.shown()
    )?;
    let remembered = server
        .registration
        .as_deref()
        .and_then(remembered_client_id);
    let default = match &remembered {
        Some(id) => format!("Enter to use {}", quoted(id)),
        None => "Enter to cancel".into(),
    };
    let question = format!("Public OAuth client ID registered with this service ({default}): ");
    let entered = prompt::line(&question, false, prompt::CONTEXT_HINT).await?;
    let client_id = public_client_id(entered, remembered.as_deref())?;
    let grant = Grant {
        state: random()?,
        verifier: random()?,
        redirect,
        client_id,
    };
    // Over SSH, or where no browser opens, the person opens the address.
    let start = format!("http://{address}/start");
    launch(&start);
    writeln!(
        crate::output::stderr(),
        "opening {start} in your browser; if none opens, open that address yourself\nwaiting up to {} minutes for sign-in to finish (Ctrl-C cancels)",
        BROWSER_WAIT.as_secs() / 60
    )?;
    let authorization = grant.authorization_url(&server);
    let Some(code) = wait(&listener, &grant, authorization, BROWSER_WAIT).await? else {
        writeln!(
            crate::output::stderr(),
            "sign-in did not finish within {} minutes",
            BROWSER_WAIT.as_secs() / 60
        )?;
        return Ok(None);
    };
    let token = match grant.redeem(&code, &client, &server.token).await {
        Ok(token) => token,
        Err(error) => {
            writeln!(
                crate::output::stderr(),
                "  browser sign-in is unavailable: token exchange at {} failed: {}\nhint: enter the token directly",
                text::public_url(server.token.as_str()),
                error.message
            )?;
            return Ok(None);
        }
    };
    if remembered.as_ref() != Some(&grant.client_id)
        && let Some(path) = &server.registration
        && remember_client_id(path, &grant.client_id).is_err()
    {
        writeln!(
            crate::output::stderr(),
            "ob could not remember the OAuth client ID in its per-user config"
        )?;
    }
    Ok(Some(token))
}
async fn wait(
    listener: &TcpListener,
    grant: &Grant,
    authorization: Url,
    limit: std::time::Duration,
) -> Result<Option<String>> {
    match tokio::time::timeout(limit, callback(listener, grant, authorization)).await {
        Ok(code) => code.map(Some),
        Err(_) => Ok(None),
    }
}
/// Run the chosen opener off the callback loop, including its fallback.
fn launch(url: &str) {
    let browser = std::env::var("BROWSER")
        .ok()
        .and_then(|spec| browser_command(&spec, url));
    #[cfg(target_os = "macos")]
    let mut platform = Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut platform = {
        let mut cmd = Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut platform = Command::new("xdg-open");
    platform.arg(url);
    std::thread::spawn(move || open_with(browser, platform));
}

fn browser_command(spec: &str, url: &str) -> Option<Command> {
    let words = shlex::split(spec)?;
    let (program, args) = words.split_first()?;
    let mut command = Command::new(program);
    command.args(args.iter().map(|arg| arg.replace("%s", url)));
    if !args.iter().any(|arg| arg.contains("%s")) {
        command.arg(url);
    }
    Some(command)
}

fn open_with(browser: Option<Command>, platform: Command) {
    for mut command in browser.into_iter().chain([platform]) {
        if command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            break;
        }
    }
}
enum Reply {
    Ignore,
    Denied {
        code: String,
        description: Option<String>,
    },
    Code(String),
}
fn read_callback(line: &str, grant: &Grant) -> Reply {
    let mut words = line.split_whitespace();
    if words.next() != Some("GET") {
        return Reply::Ignore;
    }
    let Some(target) = words.next().filter(|p| p.starts_with("/callback?")) else {
        return Reply::Ignore;
    };
    if !matches!(words.next(), Some("HTTP/1.1" | "HTTP/1.0")) || words.next().is_some() {
        return Reply::Ignore;
    }
    let Some(url) = Url::parse(&grant.redirect)
        .ok()
        .and_then(|base| base.join(target).ok())
    else {
        return Reply::Ignore;
    };
    let single = |key: &str| {
        let mut values = url
            .query_pairs()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned());
        let first = values.next()?;
        values.next().is_none().then_some(first)
    };
    if single("state").as_deref() != Some(grant.state.as_str()) {
        return Reply::Ignore;
    }
    if let Some(code) = single("error") {
        return Reply::Denied {
            code,
            description: single("error_description").filter(|text| !text.is_empty()),
        };
    }
    single("code")
        .filter(|s| !s.is_empty())
        .map(Reply::Code)
        .unwrap_or(Reply::Ignore)
}
// Only the public loopback URL goes to the OS browser launcher. The browser
// receives OAuth state and authorization parameters in an HTTP redirect.
async fn request_line(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    host: &str,
) -> Option<String> {
    let mut header = Vec::new();
    let mut reader = BufReader::new(stream).take(16 * 1024);
    loop {
        let start = header.len();
        let n = reader.read_until(b'\n', &mut header).await.ok()?;
        if n == 0 {
            return None;
        }
        if matches!(&header[start..], b"\n" | b"\r\n") {
            break;
        }
    }
    let mut lines = std::str::from_utf8(&header).ok()?.lines();
    let line = lines.next()?;
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"));
    let (_, actual) = hosts.next()?;
    (actual.trim() == host && hosts.next().is_none()).then(|| line.to_owned())
}
fn browser_reply(line: &str, grant: &Grant, authorization: &mut Option<Url>) -> (Reply, String) {
    let headers =
        "Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n";
    if matches!(line, "GET /start HTTP/1.1" | "GET /start HTTP/1.0")
        && let Some(url) = authorization.take()
    {
        return (
            Reply::Ignore,
            format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\n{headers}Content-Length: 0\r\n\r\n"),
        );
    }
    let outcome = if authorization.is_none() {
        read_callback(line, grant)
    } else {
        Reply::Ignore
    };
    let status = if matches!(outcome, Reply::Ignore) {
        "400 Bad Request"
    } else {
        "200 OK"
    };
    (
        outcome,
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Type: text/plain\r\n\r\nReturn to ob in your terminal.\n"
        ),
    )
}
fn declined(grant: &Grant, code: &str, description: Option<&str>) -> Error {
    let shown = |text: &str| {
        super::quoted(
            &text
                .replace(&grant.state, "<masked>")
                .replace(&grant.verifier, "<masked>"),
        )
    };
    let mut message = format!("authorization was declined ({})", shown(code));
    if let Some(description) = description {
        message.push_str(&format!(": {}", shown(description)));
    }
    refused(&message)
}
async fn callback(listener: &TcpListener, grant: &Grant, authorization: Url) -> Result<String> {
    let host = listener.local_addr()?.to_string();
    let mut authorization = Some(authorization);
    let mut readers = tokio::task::JoinSet::new();
    loop {
        // Browsers can open idle speculative connections before their GET.
        // Bound the number of header buffers without making any one peer block the rest.
        let result = tokio::select! {
            accepted = listener.accept(), if readers.len() < 16 => {
                let (mut socket, _) = accepted?;
                let host = host.clone();
                readers.spawn(async move {
                    let line = request_line(&mut socket, &host).await;
                    (socket, line)
                });
                continue;
            }
            result = readers.join_next(), if !readers.is_empty() => result,
        };
        let Some(Ok((mut socket, line))) = result else {
            continue;
        };
        let (outcome, reply) =
            browser_reply(line.as_deref().unwrap_or(""), grant, &mut authorization);
        let _ = socket.write_all(reply.as_bytes()).await;
        match outcome {
            Reply::Ignore => (),
            Reply::Denied { code, description } => {
                return Err(declined(grant, &code, description.as_deref()));
            }
            Reply::Code(code) => return Ok(code),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_token_server_on_another_host_is_pointed_out() {
        let shown = |authorization: &str, token: &str| {
            let server = Server {
                authorization: authorization.parse().unwrap(),
                token: token.parse().unwrap(),
                scope: String::new(),
                registration: None,
            };
            server.shown()
        };
        assert_eq!(
            shown("https://a.test/sign-in", "https://a.test/token"),
            "Authorization server: https://a.test\nToken server: https://a.test"
        );
        assert_eq!(
            shown("https://a.test/sign-in", "https://b.test/token"),
            "Authorization server: https://a.test\nToken server: https://b.test (another host, which receives the code for your token)"
        );
    }

    #[tokio::test]
    async fn oauth_response_refuses_json_past_the_depth_limit() {
        let depth = openbindings::JsonLimits::default().max_depth + 1;
        let body = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
        let response = reqwest::Response::from(http::Response::new(body));
        let error = super::response_json(response).await.unwrap_err();
        assert_eq!(error.code, "ERR_REFUSED");
        assert_eq!(
            error.message,
            "the OAuth response nests deeper than the admission limit of 10,000 levels"
        );
    }

    #[tokio::test]
    async fn browser_refusals_name_the_cause_and_direct_token_input() {
        let grant = example();
        let mut response = reqwest::Response::from(http::Response::new("12345"));
        let too_big = read_body_within(&mut response, "https://issuer.test", 4, &mut vec![])
            .await
            .unwrap_err();
        for (error, cause) in [
            (
                too_big,
                "OAuth response from https://issuer.test exceeds the JSON size limit of 4 bytes",
            ),
            (
                callback_unavailable(io::ErrorKind::PermissionDenied.into()),
                "cannot open the loopback callback for browser sign-in on 127.0.0.1",
            ),
            (
                random_failure(getrandom::Error::UNSUPPORTED),
                "the operating system could not supply randomness",
            ),
            (
                public_client_id(String::new(), None).unwrap_err(),
                "no public client ID was entered",
            ),
            (
                declined(&grant, "access_denied", Some(&grant.state)),
                "authorization was declined (\"access_denied\")",
            ),
        ] {
            assert!(error.message.contains(cause), "{}", error.message);
            assert!(!error.message.contains(&grant.state));
            assert!(error.hints.iter().any(|s| {
                s.contains("supply the token directly or give --context @FILE")
                    || s.contains("enter the ID registered with the authorization server")
            }));
        }
    }
    #[test]
    fn browser_takes_the_url_as_an_argument() {
        let url = "http://127.0.0.1:2345/start";
        for (spec, expected) in [
            (
                r#"'a browser' "new tab" --url=%s"#,
                vec!["new tab".to_owned(), format!("--url={url}")],
            ),
            (
                r#"'a browser' --new"#,
                vec!["--new".to_owned(), url.to_owned()],
            ),
        ] {
            let command = browser_command(spec, url).unwrap();
            assert_eq!(command.get_program(), "a browser");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(std::ffi::OsStr::new)
                    .collect::<Vec<_>>()
            );
        }
        assert!(browser_command("", url).is_none());
        assert!(browser_command("'unterminated", url).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn successful_browser_skips_the_platform_and_failed_browser_uses_it() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("opened");
        let platform = || {
            let mut cmd = Command::new("touch");
            cmd.arg(&marker);
            cmd
        };
        open_with(Some(Command::new("true")), platform());
        assert!(!marker.exists());
        open_with(Some(Command::new("false")), platform());
        assert!(marker.exists());
    }

    #[test]
    fn the_sign_in_question_names_the_hosts_the_annotation_gives() {
        let hosts = |v: Value| signs_in(|| super::hosts(&v));
        assert_eq!(
            hosts(serde_json::json!({
                "authorizationUrl": "https://auth.example.com/authorize",
                "tokenUrl": "https://auth.example.com/token",
                "metadataUrl": "https://meta.example.com/.well-known/oauth-authorization-server"
            })),
            ["auth.example.com"]
        );
        assert_eq!(
            hosts(serde_json::json!({
                "authorizationUrl": "https://auth.example.com/authorize",
                "tokenUrl": "https://tokens.example.com:8443/token"
            })),
            ["auth.example.com", "tokens.example.com:8443"]
        );
        // Metadata is read only for an endpoint the annotation leaves out.
        assert_eq!(
            hosts(serde_json::json!({
                "metadataUrl": "https://login.example.com/.well-known/openid-configuration"
            })),
            ["login.example.com"]
        );
        assert_eq!(
            hosts(serde_json::json!({
                "authorizationUrl": "https://auth.example.com/authorize",
                "metadataUrl": "https://login.example.com/meta"
            })),
            ["auth.example.com", "login.example.com"]
        );
        // A URL the sign-in would refuse names no host.
        assert!(
            hosts(serde_json::json!({
                "authorizationUrl": "http://auth.example.com/authorize",
                "tokenUrl": "not a url"
            }))
            .is_empty()
        );
    }
    #[test]
    fn a_browser_sign_in_is_offered_only_with_an_authorization_endpoint_to_reach() {
        let sign_in = |v: &Value| signs_in(|| super::sign_in(v));
        let offers = |v: Value| sign_in(&v).is_ok();
        assert!(offers(serde_json::json!({
            "authorizationUrl": "https://auth.example.com/authorize",
            "tokenUrl": "https://auth.example.com/token"
        })));
        // Metadata can name the authorization endpoint the annotation leaves out.
        assert!(offers(serde_json::json!({
            "metadataUrl": "https://login.example.com/.well-known/openid-configuration"
        })));
        // With only one endpoint, resolving the other would read metadata too.
        assert!(!offers(serde_json::json!({
            "authorizationUrl": "https://auth.example.com/authorize",
            "metadataUrl": "http://login.example.com/meta"
        })));
        assert!(offers(serde_json::json!({
            "authorizationUrl": "https://auth.example.com/authorize",
            "metadataUrl": "https://login.example.com/meta"
        })));
        for host in ["localhost", "127.3.2.1", "[::1]"] {
            assert!(offers(serde_json::json!({
                "authorizationUrl": format!("http://{host}/authorize"),
                "tokenUrl": format!("http://{host}/token")
            })));
        }
        // Server::resolve could not redeem a code with no token endpoint
        // given and no metadata to name one.
        for annotation in [
            serde_json::json!({"authorizationUrl": "https://auth.example.com/authorize"}),
            serde_json::json!({"authorizationUrl": "http://127.0.0.1/authorize"}),
            serde_json::json!({
                "authorizationUrl": "https://auth.example.com/authorize",
                "scopes": {"balance:read": ""}
            }),
        ] {
            assert_eq!(
                sign_in(&annotation),
                Err("the scheme gives no token or metadata endpoint".into())
            );
        }
        // A member present but not a URL is given, as Server::resolve takes
        // it, so metadata does not stand in for it.
        for token in [Value::Null, serde_json::json!(5)] {
            assert_eq!(
                sign_in(&serde_json::json!({
                    "authorizationUrl": "https://auth.example.com/authorize",
                    "tokenUrl": token,
                    "metadataUrl": "https://login.example.com/meta"
                })),
                Err("tokenUrl is neither HTTPS nor loopback HTTP".into())
            );
        }
        // A client-credentials server gives a token endpoint and scopes only.
        assert!(!offers(serde_json::json!({
            "tokenUrl": "https://auth.example.com/token",
            "scopes": {"balance:read": ""}
        })));
        assert!(!offers(serde_json::json!({"scopes": {"balance:read": ""}})));
        // An authorization endpoint the sign-in would refuse is no offer,
        // and metadata does not stand in for one the annotation gives.
        assert!(!offers(serde_json::json!({
            "authorizationUrl": "http://auth.example.com/authorize",
            "metadataUrl": "https://login.example.com/meta"
        })));
    }
    use super::*;
    use crate::service::invoke::now_without_a_call;

    /// These tests sign in for no interface from an address.
    fn signs_in<T>(work: impl FnOnce() -> T) -> T {
        now_without_a_call(OwnRequest::SourceCommand, work)
    }

    #[tokio::test]
    #[ignore = "requires a loopback listener"]
    async fn browser_sign_in_reaches_a_loopback_http_authorization_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let annotation = serde_json::json!({"authorizationUrl": format!("{origin}/authorize"), "tokenUrl":format!("{origin}/token")});
        assert!(signs_in(|| sign_in(&annotation)).is_ok());
        let client = Client::default();
        let resolved = Server::resolve(&annotation, &client);
        let server = without_a_call(OwnRequest::SourceCommand, resolved)
            .await
            .unwrap_or_else(|error| panic!("{}", error.message));
        let url = example().authorization_url(&server);
        let serve = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("GET /authorize?"));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url)
            .send();
        let (_, response) = tokio::join!(serve, request);
        assert_eq!(response.unwrap().status(), 200);
        assert_eq!(
            signs_in(|| {
                sign_in(&serde_json::json!({"authorizationUrl":"http://remote.test/auth"}))
            }),
            Err("authorizationUrl is neither HTTPS nor loopback HTTP".into())
        );
    }

    fn example() -> Grant {
        Grant {
            state: "opaque-state".into(),
            verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
            redirect: "http://127.0.0.1:32101/callback".into(),
            client_id: "registered public client".into(),
        }
    }
    #[test]
    fn public_authorization_uses_s256_and_keeps_the_verifier_private() {
        let grant = example();
        let server = Server {
            registration: None,
            authorization: Url::parse("https://example.com/authorize?tenant=demo").unwrap(),
            token: Url::parse("https://example.com/token").unwrap(),
            scope: "read write".into(),
        };
        let url = grant.authorization_url(&server);
        assert!(!url.as_str().contains(&grant.verifier));
        let pairs: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
        assert_eq!(pairs["tenant"], "demo");
        assert_eq!(pairs["state"], grant.state);
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(
            pairs["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(pairs["redirect_uri"], grant.redirect);
        assert_eq!(pairs["client_id"], grant.client_id);
        assert_eq!(pairs["scope"], "read write");
    }
    #[test]
    fn only_the_expected_callback_can_finish_authorization() {
        let grant = example();
        for query in [
            "code=wrong",
            "state=other&code=wrong",
            "state=opaque-state&state=other&code=wrong",
            "state=opaque-state&code=a&code=b",
            "state=opaque-state&code=",
        ] {
            let line = format!("GET /callback?{query} HTTP/1.1");
            assert!(matches!(read_callback(&line, &grant), Reply::Ignore));
        }
        assert!(matches!(
            read_callback(
                "GET /callback?state=opaque-state&error=access_denied&error_description=No%0Aconsent HTTP/1.1",
                &grant
            ),
            Reply::Denied { code, description: Some(description) }
                if code == "access_denied" && description == "No\nconsent"
        ));
        assert!(
            matches!(read_callback("GET /callback?code=a%2Bb&state=opaque-state HTTP/1.1",&grant), Reply::Code(code) if code == "a+b")
        );
        for url in [
            "http://example.com/token",
            "https://user:pass@example.com/token",
            "https://example.com/token#fragment",
        ] {
            let error = signs_in(|| endpoint(Some(url))).unwrap_err();
            assert!(
                error.message.contains("needs an HTTPS"),
                "{}",
                error.message
            );
        }
    }
    // e2e7 ci F12: an OAuth server that does not answer in time is said
    // as every other read of ob's is (STYLE S4).
    #[tokio::test(start_paused = true)]
    async fn an_oauth_server_that_does_not_answer_says_how_long_ob_waited() {
        let url = Url::parse("https://example.com/token?ticket=1").unwrap();
        let clients = Client::default();
        let exchange = within(&url, &clients, async |_| std::future::pending().await);
        let error = without_a_call(OwnRequest::SourceCommand, exchange)
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.message,
            "cannot read https://example.com/token: it did not answer within 30 seconds"
        );
        assert_eq!((error.status, error.code.as_str()), (3, "ERR_REFUSED"));
    }
    // Panel r14 item 33: an exchange is never sent past a proxy variable ob
    // cannot use. The check reads the environment, so it runs again in a
    // process of its own whose environment names one.
    #[tokio::test]
    async fn an_exchange_is_not_sent_past_a_proxy_ob_cannot_use() {
        if std::env::var_os("OB_TEST_OAUTH_PROXY").is_none() {
            let mut run = std::process::Command::new(std::env::current_exe().unwrap());
            run.args([
                "--exact",
                "service::oauth::tests::an_exchange_is_not_sent_past_a_proxy_ob_cannot_use",
            ]);
            for name in [
                "HTTPS_PROXY",
                "ALL_PROXY",
                "all_proxy",
                "NO_PROXY",
                "no_proxy",
            ] {
                run.env_remove(name);
            }
            let run = run
                .env_remove("REQUEST_METHOD")
                .env("OB_TEST_OAUTH_PROXY", "1")
                .env("https_proxy", "ftp://joe:secret@proxy.example")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && out.contains(" 1 passed"), "{run:?}");
            return;
        }
        let url = Url::parse("https://example.com/token").unwrap();
        let sent = async |_| unreachable!("the exchange was sent");
        let clients = Client::default();
        let exchange = within(&url, &clients, sent);
        let error = without_a_call(OwnRequest::SourceCommand, exchange)
            .await
            .err()
            .unwrap();
        // Windows has one variable whatever the case of its name, which ob
        // names as it looks it up.
        assert!(error.hints.iter().any(|s| s.contains("--context @FILE")));
        let name = if cfg!(windows) {
            "HTTPS_PROXY"
        } else {
            "https_proxy"
        };
        assert_eq!(
            error.message,
            format!(
                "cannot read https://example.com/token: {name} names the proxy ftp://proxy.example, and ob uses only http and https proxies"
            )
        );
        assert_eq!((error.status, error.code.as_str()), (3, "ERR_REFUSED"));
    }
    #[tokio::test]
    async fn browser_handoff_and_callback_work_over_an_in_process_stream() {
        let grant = example();
        let mut authorization = Url::parse("https://example.com/login?state=opaque-state").ok();
        let host = "127.0.0.1:32101";
        for (path, authority, status) in [
            ("/start", "wrong.example", "400"),
            ("/callback?code=too-early&state=opaque-state", host, "400"),
            ("/start", host, "302"),
            ("/start", host, "400"),
            (
                "/callback?code=returned-code&state=opaque-state",
                host,
                "200",
            ),
        ] {
            let (mut browser, mut listener) = tokio::io::duplex(256);
            let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
            browser.write_all(request.as_bytes()).await.unwrap();
            let line = request_line(&mut listener, host).await;
            let (outcome, response) =
                browser_reply(line.as_deref().unwrap_or(""), &grant, &mut authorization);
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
            assert_eq!(
                response.contains("Location: https://example.com/login?state=opaque-state"),
                status == "302"
            );
            assert!(!response.contains("returned-code"));
            if status == "200" {
                assert!(matches!(outcome, Reply::Code(code) if code == "returned-code"));
            }
        }
    }
    #[tokio::test]
    #[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
    async fn waiting_for_the_browser_ends_when_its_limit_passes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authorization = Url::parse("https://example.com/authorize").unwrap();
        let limit = std::time::Duration::from_millis(50);
        let began = std::time::Instant::now();
        let result = wait(&listener, &example(), authorization, limit).await;
        assert!(matches!(result, Ok(None)) && began.elapsed() >= limit);
    }
    #[tokio::test]
    #[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
    async fn real_loopback_callback_returns_the_code_without_reflecting_it() {
        let mut grant = example();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        grant.redirect = format!("http://{addr}/callback");
        let authorization = Url::parse("https://example.com/authorize?state=opaque-state").unwrap();
        let browser = async {
            for (path, expected) in [
                ("/start", "302"),
                ("/callback?code=returned-code&state=opaque-state", "200"),
            ] {
                let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).await.unwrap();
                assert!(response.starts_with(&format!("HTTP/1.1 {expected}")));
                assert!(!response.contains("returned-code"));
            }
        };
        let (result, ()) = tokio::join!(callback(&listener, &grant, authorization), browser);
        assert!(matches!(result, Ok(code) if code == "returned-code"));
    }
}

#[cfg(test)]
#[test]
fn refused_exchanges_name_the_endpoint_and_leave_secrets_out_of_the_next_step() {
    let url = Url::parse("https://issuer.test/token?private=secret").unwrap();
    for status in [reqwest::StatusCode::UNAUTHORIZED, reqwest::StatusCode::OK] {
        let body = JsonValue::parse(
            r#"{"error":"invalid_grant","error_description":"invalid my-verifier"}"#,
        )
        .unwrap();
        let error = token_response(&url, status, Ok(body), &[("code_verifier", "my-verifier")])
            .expect_err("refusal");
        assert!(error.message.contains("https://issuer.test"));
        if !status.is_success() {
            assert!(error.message.contains("401"));
        }
        assert!(error.message.contains("invalid_grant"));
        assert!(!error.message.contains("my-verifier") && !error.message.contains("private"));
        assert!(error.hints[0].contains("--context @FILE"));
    }
    let Err(error) = tokens(&url, "public", JsonValue::parse("{}").unwrap()) else {
        panic!("expected missing token")
    };
    assert!(
        error
            .message
            .contains("tokenUrl at https://issuer.test returned no access_token")
    );
    assert!(error.hints[0].contains("--context @FILE"));
}

#[cfg(test)]
#[test]
fn only_bearer_or_an_omitted_type_can_supply_a_token() {
    let url = Url::parse("https://issuer.test/token").unwrap();
    let exchange = |kind: &str| {
        let body = JsonValue::parse(format!(
            r#"{{"access_token":"private-access","refresh_token":"private-renewal"{kind}}}"#
        ))
        .unwrap();
        token_response(
            &url,
            reqwest::StatusCode::OK,
            Ok(body),
            &[("code", "private-code")],
        )
    };
    for kind in ["", r#","token_type":"bEaReR""#] {
        assert!(exchange(kind).is_ok());
    }
    for kind in [
        r#""mac""#,
        r#""DPoP""#,
        "null",
        "0",
        r#""""#,
        r#""private-access private-renewal private-code""#,
    ] {
        let err = exchange(&format!(r#","token_type":{kind}"#)).expect_err("unsupported type");
        assert!(err.message.contains("unsupported token_type"));
        assert!(!err.message.contains("private-"));
    }
}
/// Without a call and without a reason there is no sign-in, and nothing is asked.
#[cfg(test)]
#[tokio::test]
async fn a_sign_in_that_belongs_to_nothing_is_refused() {
    let place = "https://login.example.com/authorize";
    let annotation = serde_json::json!({"authorizationUrl": place, "tokenUrl": place});
    let lost = "ob lost track of the interface that this is for, so it sent nothing";
    let why = sign_in(&annotation).unwrap_err();
    assert_eq!(why, format!("authorizationUrl: {lost}"));
    let url = Url::parse(place).unwrap();
    let clients = Client::default();
    let exchange = within(&url, &clients, async |_| unreachable!("it was sent"));
    let error = exchange.await.err().unwrap();
    assert_eq!((error.status, &*error.message), (3, lost));
    let own = || sign_in(&annotation);
    let own = invoke::now_without_a_call(invoke::OwnRequest::SourceCommand, own);
    assert_eq!(own, Ok(()));
}
/// The token server of a stored sign-in is judged again when the token is renewed.
#[cfg(test)]
#[tokio::test]
async fn an_address_leads_to_no_renewal_inside() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = async |renewed: Option<(String, Renewal)>| {
        assert!(renewed.is_none());
        let wait = std::time::Duration::from_millis(50);
        tokio::time::timeout(wait, listener.accept()).await.is_ok()
    };
    for host in ["127.0.0.1", "localhost"] {
        let inside = || Renewal {
            endpoint: format!("https://{host}:{port}/token"),
            ..Renewal::fixture()
        };
        let url = Url::parse("https://api.example.com/obi.json").unwrap();
        let by = crate::network::address::HandedOut::by(&url, None).unwrap();
        let renewed = invoke::in_a_call_from(by, inside().renew()).await;
        assert!(!asked(renewed).await, "{host}: a request came");
        // A file of the person's own may. This one hangs up before it is secured.
        let own = invoke::in_a_call(inside().renew());
        let (renewed, came) = tokio::join!(own, async {
            let wait = std::time::Duration::from_secs(10);
            tokio::time::timeout(wait, listener.accept()).await.is_ok()
        });
        assert!(renewed.is_none() && came, "{host}: no request came");
        while asked(None).await {}
    }
}
/// The places of a sign-in that an interface at an address names follow the rule
/// of its calls, and nothing is asked of them.
#[cfg(test)]
#[tokio::test]
async fn an_address_leads_to_no_sign_in_inside() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let inside = format!("http://{}/token", listener.local_addr().unwrap());
    let url = Url::parse("https://api.example.com/obi.json").unwrap();
    let from = || crate::network::address::HandedOut::by(&url, None).unwrap();
    let outside = "https://login.example.com/authorize";
    for annotation in [
        serde_json::json!({"authorizationUrl": outside, "tokenUrl": inside}),
        serde_json::json!({"authorizationUrl": inside, "tokenUrl": outside}),
        serde_json::json!({"metadataUrl": inside}),
        serde_json::json!({"authorizationUrl": outside, "tokenUrl": "https://10.0.0.1/token"}),
    ] {
        let own = || sign_in(&annotation);
        let own = invoke::now_without_a_call(invoke::OwnRequest::SourceCommand, own);
        assert_eq!(own, Ok(()), "{annotation}");
        invoke::in_a_call_from(from(), async {
            let why = sign_in(&annotation).unwrap_err();
            assert!(
                why.contains("on this computer or in a private network"),
                "{why}"
            );
            let resolved = Server::resolve(&annotation, &Client::default()).await;
            assert!(resolved.is_err(), "{annotation}");
        })
        .await;
    }
    let nobody =
        tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept()).await;
    assert!(nobody.is_err(), "a request came");
    // The host and port that handed out the JSON are excepted.
    let own = Url::parse(&inside).unwrap();
    let by = crate::network::address::HandedOut::by(&own, Some([127, 0, 0, 1].into()));
    let annotation = serde_json::json!({"authorizationUrl": inside, "tokenUrl": inside});
    invoke::in_a_call_from(by.unwrap(), async {
        assert_eq!(sign_in(&annotation), Ok(()));
    })
    .await;
}
