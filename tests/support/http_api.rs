//! A local HTTP API with a live OpenAPI 3.1 document, for driving the built-in
//! example.openapi@1 kind over real loopback sockets. Adapted from the kind
//! review's Python server (rv-kinds/e2e/server.py). Two listeners: `main`
//! serves the document and the API; `other` stands in for a host the user
//! never named. `moved` makes the live document name `other` as its server.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug)]
pub struct Seen {
    pub listener: &'static str,
    pub method: String,
    pub target: String,
    /// Header names in lower case, as sent.
    pub headers: Vec<(String, String)>,
}
impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A document served at /custom: its content type and bytes.
type Served = Arc<Mutex<Option<(&'static str, Vec<u8>)>>>;

pub struct Api {
    pub main: u16,
    pub other: u16,
    moved: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<Seen>>>,
    document: Served,
}

impl Api {
    pub fn start() -> Self {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Self {
            main: a.local_addr().unwrap().port(),
            other: b.local_addr().unwrap().port(),
            moved: Arc::default(),
            log: Arc::default(),
            document: Arc::default(),
        };
        for (name, listener) in [("main", a), ("OTHER-HOST", b)] {
            let (main, other) = (api.main, api.other);
            let (moved, log, document) = (api.moved.clone(), api.log.clone(), api.document.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let ctx = Ctx {
                        name,
                        main,
                        other,
                        moved: moved.clone(),
                        log: log.clone(),
                        document: document.clone(),
                    };
                    std::thread::spawn(move || ctx.serve(stream));
                }
            });
        }
        api
    }
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.main)
    }
    pub fn other_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.other)
    }
    /// Make the live document name the other listener as its server.
    pub fn move_server(&self, moved: bool) {
        self.moved.store(moved, Ordering::SeqCst);
    }
    /// Serve these bytes at /custom with this content type.
    pub fn serve_document(&self, content_type: &'static str, bytes: impl Into<Vec<u8>>) {
        *self.document.lock().unwrap() = Some((content_type, bytes.into()));
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }
}

struct Ctx {
    name: &'static str,
    main: u16,
    other: u16,
    moved: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<Seen>>>,
    document: Served,
}

pub fn document(server: &str) -> Value {
    let ok = |schema: Value| json!({"description":"ok","content":{"application/json":{"schema":schema}}});
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Review API", "version": "2.0.0"},
        "servers": [{"url": server}],
        "paths": {
            "/items": {
                "get": {
                    "operationId": "listItems",
                    "parameters": [
                        {"in": "query", "name": "limit", "schema": {"type": "integer"}},
                        {"in": "header", "name": "X-Trace", "schema": {"type": "string"}}
                    ],
                    "responses": {"200": ok(json!({"type": "object"}))}
                }
            },
            "/both": {
                "get": {
                    "operationId": "jsonOrXml",
                    "responses": {"200": {"description": "either", "content": {
                        "application/json": {"schema": {"type": "object"}},
                        "application/xml": {"schema": {"type": "object"}}
                    }}}
                }
            },
            "/huge": {"get": {"operationId": "huge", "responses": {"200": ok(json!(true))}}},
            "/malformed": {"get": {"operationId": "malformed", "responses": {"200": ok(json!(true))}}},
            "/deep": {"get": {"operationId": "deep", "responses": {"200": ok(json!(true))}}},
            "/undeclared": {"get": {"operationId": "undeclared", "responses": {"200": ok(json!(true))}}},
            "/redirect": {"get": {"operationId": "redirected", "responses": {"200": ok(json!(true))}}}
        }
    })
}

impl Ctx {
    fn serve(self, stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let mut headers = Vec::new();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                break;
            }
            if let Some((name, value)) = header.trim_end().split_once(':') {
                headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
            }
        }
        let length = headers
            .iter()
            .find(|(n, _)| n == "content-length")
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(0usize);
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let seen = Seen {
            listener: self.name,
            method,
            target: target.clone(),
            headers,
        };
        self.log.lock().unwrap().push(seen.clone());
        let echo = || {
            let headers: serde_json::Map<String, Value> = seen
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect();
            json!({"echo": {"listener": seen.listener, "method": seen.method,
                "target": seen.target, "headers": headers}})
            .to_string()
            .into_bytes()
        };
        let path = target.split('?').next().unwrap_or_default();
        let (status, ty, bytes, location): (u16, &str, Vec<u8>, Option<String>) = match path {
            "/spec.json" => {
                let port = if self.moved.load(Ordering::SeqCst) {
                    self.other
                } else {
                    self.main
                };
                let server = format!("http://127.0.0.1:{port}/api");
                (
                    200,
                    "application/json",
                    document(&server).to_string().into_bytes(),
                    None,
                )
            }
            "/custom" => match self.document.lock().unwrap().clone() {
                Some((ty, bytes)) => (200, ty, bytes, None),
                None => (404, "application/json", b"{}".to_vec(), None),
            },
            "/moved-spec.json" => (
                302,
                "",
                Vec::new(),
                Some(format!("http://127.0.0.1:{}/spec.json", self.main)),
            ),
            "/api/huge" => {
                let mut body = b"[\"".to_vec();
                body.resize(5 * 1024 * 1024, b'x');
                body.extend_from_slice(b"\"]");
                (200, "application/json", body, None)
            }
            "/api/malformed" => (200, "application/json", b"{\"a\":".to_vec(), None),
            "/api/deep" => {
                let mut body = vec![b'['; 5000];
                body.extend(std::iter::repeat_n(b']', 5000));
                (200, "application/json", body, None)
            }
            "/api/undeclared" => (500, "application/json", b"{\"stack\":1}".to_vec(), None),
            "/api/redirect" => (
                307,
                "",
                Vec::new(),
                Some(format!("http://127.0.0.1:{}/api/items", self.main)),
            ),
            "/api/both" => (200, "application/xml", b"<a/>".to_vec(), None),
            _ => (200, "application/json", echo(), None),
        };
        let mut out = stream;
        let mut head = format!("HTTP/1.1 {status} Status\r\n");
        if !ty.is_empty() {
            head.push_str(&format!("Content-Type: {ty}\r\n"));
        }
        if let Some(location) = location {
            head.push_str(&format!("Location: {location}\r\n"));
        }
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        ));
        let _ = out.write_all(head.as_bytes());
        let _ = out.write_all(&bytes);
    }
}
