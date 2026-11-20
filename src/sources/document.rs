//! R1 distinguishes an origin (SDK discovery) from a document URL.
use super::*;

pub(super) fn read(argument: &str) -> Result<Loaded> {
    let Some(scheme) = argument.split_once("://").map(|(s, _)| s) else {
        return shared(argument);
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return shared(argument);
    }
    let url = reqwest::Url::parse(argument).map_err(|_| Error::usage("invalid document URL"))?;
    if has_credentials(&url) {
        return Err(Error::usage(
            "ob fetches documents without credentials; give a file or -",
        ));
    }
    if url.path() == "/" && url.query().is_none() && url.fragment().is_none() {
        return shared(argument);
    }
    let bytes = runtime()?.block_on(fetch(url, argument))?;
    obi::from_bytes(argument, bytes).map_err(problem)
}
fn has_credentials(url: &reqwest::Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}
fn shared(arg: &str) -> Result<Loaded> {
    obi::Reader::default().read(arg).map_err(problem)
}
fn problem(p: obi::Problem) -> Error {
    Error {
        message: p.text(),
        status: p.status,
        hints: p.hints,
    }
}
async fn fetch(url: reqwest::Url, arg: &str) -> Result<Vec<u8>> {
    // Recheck on each hop. A redirect cannot authorize submitting a password.
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if has_credentials(attempt.url()) || !matches!(attempt.url().scheme(), "https" | "http") {
            attempt.error("invalid redirect")
        } else if attempt.previous().len() >= 10 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    });
    let client = reqwest::Client::builder()
        .redirect(policy)
        .referer(false)
        .build()
        .map_err(|_| Error::usage("cannot start HTTP client"))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| Error::usage(format!("cannot fetch {}", text::visible(arg))))?;
    let status = response.status().as_u16();
    if matches!(status, 401 | 403) {
        let message = format!(
            "{} asks for sign-in ({status}), which ob does not supply",
            text::visible(arg)
        );
        let hint = format!(
            "fetch it with a tool that can sign in and give ob the file or standard input: curl -sfL {} > <file>",
            text::shell(arg)
        );
        return Err(Error::usage(message).hint(hint));
    }
    if !response.status().is_success() {
        return Err(Error::usage(format!(
            "{} answered HTTP {status}",
            text::visible(arg)
        )));
    }
    let limit = openbindings::JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::usage("could not read the HTTP response body"))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(Error::usage(format!(
                "the document exceeds the {limit}-byte admission limit"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
