//! In-process HTTP responses, including single hops through discovery redirects.
use openbindings_http_discovery::{Header, HttpResponse, RequestError, ResponseBody};
use std::{
    future::Future,
    io::{Cursor, Read},
    pin::Pin,
};

pub(super) struct Body(Cursor<Vec<u8>>);
impl ResponseBody for Body {
    async fn read(&mut self, dst: &mut [u8]) -> Result<usize, RequestError> {
        Ok(self.0.read(dst).unwrap())
    }
}
type Response = Pin<Box<dyn Future<Output = Result<HttpResponse<Body>, super::HopError>>>>;
pub(super) fn request(url: String) -> Response {
    // A server that accepts the request and never answers.
    if url == "https://test.example/hang" {
        return Box::pin(std::future::pending());
    }
    let mut headers = vec![];
    let generated;
    let tasks = crate::task_fixture::document(crate::task_fixture::installed_kind());
    let (status, bytes): (u16, &[u8]) = match url.as_str() {
        "https://api.example.com/.well-known/openbindings" => (200, tasks.as_bytes()),
        // Discovery servers whose media types DISC-S-02 does and does not name.
        "https://json.example/.well-known/openbindings" => {
            headers.push(Header::new(
                "Content-Type",
                "Application/JSON; charset=utf-8",
            ));
            (200, tasks.as_bytes())
        }
        "https://octet.example/.well-known/openbindings" => {
            headers.push(Header::new("Content-Type", "application/octet-stream"));
            (200, tasks.as_bytes())
        }
        "https://untyped.example/.well-known/openbindings" => (200, tasks.as_bytes()),
        "https://api.example.com/openapi.json" => (
            200,
            br#"{"openapi":"3.1.0","info":{"title":"Tasks","version":"1"},"paths":{}}"#,
        ),
        "https://contracts.example.com/acme/tasks-2.0.0.obi.json" => (
            200,
            include_bytes!("../fixtures/validate/acme-tasks.obi.json"),
        ),
        "https://partners.example.com/.well-known/openbindings" => (401, b""),
        // What a test wrote as `echo` in the folder ob runs in.
        "https://test.example/echo" => {
            generated = std::fs::read_to_string("echo").unwrap();
            (200, generated.as_bytes())
        }
        "https://test.example/" => (200, br#"{"openbindings":"0.2.0","operations":{}}"#),
        "https://test.example/denied" | "https://test.example/denied?ticket=fixture-private" => {
            (403, b"")
        }
        "https://test.example/deep"
        | "https://test.example/deep-foreign"
        | "https://test.example/deep-bad"
        | "https://test.example/deep-duplicate" => {
            let suffix = match url.rsplit('/').next() {
                Some("deep") => r#","openbin\u0064ings":"0.2.0"}"#,
                Some("deep-foreign") => r#","openbindings":"0.3.0"}"#,
                Some("deep-duplicate") => r#","openbindings":"0.2.0","openbin\u0064ings":"0.2.0"}"#,
                _ => r#","openbindings":"0.2.0"} invalid"#,
            };
            generated = format!(
                r#"{{"\ud800":{}0{}{suffix}"#,
                "[".repeat(10001),
                "]".repeat(10001)
            );
            (200, generated.as_bytes())
        }
        "https://test.example/next" | "https://test.example/next?ticket=fixture-private" => (
            200,
            b"{ \"openbindings\" : \"0.3.0\", \"x\": 1, \"x\":2 }\n",
        ),
        "https://test.example/draft" => (200, b"{\"openbindings\":\"0.2.0\",\"operations\":false}"),
        "https://test.example/repeated" => (
            200,
            b"{\"openbindings\":\"0.2.0\",\"openbindings\":\"0.2.0\"}",
        ),
        "https://test.example/broken" => (200, b"this is not JSON"),
        "https://test.example/unversioned" => (200, b"{\"openbindings\":\"x\"}"),
        "https://test.example/bad-direct" => (500, b""),
        "https://test.example/redirect" | "https://redirect.example/.well-known/openbindings" => {
            headers.push(Header::new(
                "Location",
                "https://api.example.com/.well-known/openbindings",
            ));
            (302, b"")
        }
        "https://test.example/presigned" | "https://gated.example/.well-known/openbindings" => {
            headers.push(Header::new(
                "Location",
                "https://storage.example/private?X-Signature=fixture-signature#part",
            ));
            (302, b"")
        }
        "https://storage.example/private?X-Signature=fixture-signature" => (403, b""),
        "https://test.example/credentials" => {
            headers.push(Header::new(
                "Location",
                "https://user:secret@example.com/path",
            ));
            (301, b"")
        }
        _ => (404, b""),
    };
    // A server names the media type it serves, as DISC-S-02 asks; the
    // routes above that set their own show the others.
    if status == 200 && headers.is_empty() && !url.starts_with("https://untyped.example/") {
        headers.push(Header::new(
            "Content-Type",
            "application/vnd.openbindings+json",
        ));
    }
    let response = HttpResponse {
        final_url: Some(url),
        status,
        headers,
        body: Body(Cursor::new(bytes.to_vec())),
    };
    Box::pin(std::future::ready(Ok(response)))
}
