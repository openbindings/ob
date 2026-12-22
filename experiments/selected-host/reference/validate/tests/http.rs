//! Both one-shot HTTP hosts on an ephemeral loopback port, with a real
//! client: outcomes match the native implementation, refusals match across
//! designs, and timeouts and cancellation stop a host in a controlled way.
mod common;
use common::{DESIGNS, FIXTURES, OPERATION, Response, fixture, post, serve};
use ob_host_trial::{
    b::{self, service::Service},
    native::{self, DocumentLimits, Implementation, VALIDATE_DOCUMENT},
    shared::{
        APP_OBI,
        config::{Config, HttpPolicy},
        http::{self, Cancel, ServeError, Served, Stopped},
        render,
    },
};
use serde_json::json;
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    thread,
    time::{Duration, Instant},
};

/// Both designs answer `request` alike; the response.
fn both(config: &Config, implementations: &[Implementation], request: Vec<u8>) -> Response {
    let answers = DESIGNS.map(|design| {
        let (served, response) = serve(
            design,
            APP_OBI,
            implementations,
            config,
            &Cancel::default(),
            Some(request.clone()),
        );
        let response = response.expect("a client");
        assert_eq!(
            served,
            Ok(Served {
                status: response.status
            }),
            "{design:?}"
        );
        response
    });
    let [a, b] = answers;
    assert_eq!(a, b);
    a
}

#[test]
fn every_fixture_is_answered_as_the_native_outcome_says() {
    let config = Config::ob_default();
    for name in FIXTURES {
        let bytes = fixture(name);
        let response = both(
            &config,
            &[VALIDATE_DOCUMENT],
            post(&format!("/operations/{OPERATION}"), &bytes),
        );
        let expected = render::json(&native::validate(&bytes, &config.limits));
        assert_eq!(
            (response.status, &response.body),
            (200, &expected),
            "{name}"
        );
    }
    // By alias, and percent-encoded.
    let bytes = fixture("valid.obi.json");
    for target in ["/operations/validate", "/operations/validate%44ocument"] {
        let response = both(&config, &[VALIDATE_DOCUMENT], post(target, &bytes));
        assert_eq!(
            (response.status, &response.body["conclusion"]),
            (200, &json!("conformant")),
            "{target}"
        );
    }
}

/// An octet-stream body that is not UTF-8 reaches the operation raw.
#[test]
fn a_non_utf8_body_is_answered_as_the_native_outcome_says() {
    let config = Config::ob_default();
    let body = common::NON_UTF8;
    let mut request = format!(
        "POST /operations/validate HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    let response = both(&config, &[VALIDATE_DOCUMENT], request);
    let expected = render::json(&native::validate(body, &config.limits));
    assert_eq!((response.status, &response.body), (200, &expected));
    assert_eq!(response.body["findings"][0]["code"], "utf8");
}

#[test]
fn refusals_match_across_designs() {
    let mut config = Config::with_limits(DocumentLimits::custom(64, 100, 1000));
    config.http.max_head_bytes = 256;
    let valid = br#"{"openbindings":"0.2.0","operations":{}}"#;
    let long = format!(
        "POST /operations/validate HTTP/1.1\r\nX-Long: {}\r\n\r\n",
        "x".repeat(400)
    );
    let cases: [(Vec<u8>, u16, &str); 11] = [
        (post("/operations/", valid), 400, "ERR_OPERATION_MISSING"),
        (post("/operations", valid), 400, "ERR_OPERATION_MISSING"),
        (
            post("/operations/nope", valid),
            404,
            "ERR_OPERATION_NOT_FOUND",
        ),
        (post("/elsewhere", valid), 404, "ERR_ROUTE_NOT_FOUND"),
        (post("/operations/%zz", valid), 400, "ERR_REQUEST_MALFORMED"),
        (
            b"GET /operations/validate HTTP/1.1\r\n\r\n".to_vec(),
            405,
            "ERR_METHOD_NOT_ALLOWED",
        ),
        (
            b"POST /operations/validate HTTP/1.1\r\n\r\n".to_vec(),
            411,
            "ERR_LENGTH_REQUIRED",
        ),
        (
            b"POST /operations/validate HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(),
            501,
            "ERR_TRANSFER_ENCODING",
        ),
        // Only the head is sent: the host refuses before reading a body.
        (
            b"POST /operations/validate HTTP/1.1\r\nContent-Length: 1000\r\n\r\n".to_vec(),
            413,
            "ERR_REQUEST_TOO_LARGE",
        ),
        (b"hello\r\n\r\n".to_vec(), 400, "ERR_REQUEST_MALFORMED"),
        (long.into_bytes(), 431, "ERR_REQUEST_HEAD_TOO_LARGE"),
    ];
    for (request, status, code) in cases {
        let response = both(&config, &[VALIDATE_DOCUMENT], request);
        assert_eq!(
            (response.status, &response.body["error"]["code"]),
            (status, &json!(code))
        );
    }
    let response = both(&config, &[], post("/operations/validate", valid));
    assert_eq!(
        (response.status, &response.body["error"]["code"]),
        (501, &json!("ERR_OPERATION_UNIMPLEMENTED"))
    );
}

/// The body limit is the document limit and one byte, as ob reads; within
/// it the low custom admission limits answer undetermined.
#[test]
fn custom_limits_bound_the_body_and_admission() {
    let config = Config::with_limits(DocumentLimits::custom(64, 2, 1000));
    assert_eq!(config.http.max_body_bytes, 65);
    let deep = br#"{"openbindings":"0.2.0","operations":{"a":{}}}"#;
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", deep),
    );
    assert_eq!(response.body["conclusion"], "undetermined");
    assert_eq!(response.body["findings"][0]["code"], "depth-limit");
    let over = vec![b' '; 66];
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &over),
    );
    assert_eq!(response.status, 413);
    let at_bound = vec![b' '; 65];
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &at_bound),
    );
    assert_eq!(response.body["findings"][0]["code"], "byte-limit");
}

/// A transport cap above the document limits' read bound is held to it; a
/// smaller one applies as configured.
#[test]
fn the_body_cap_is_the_smaller_of_the_policy_and_the_read_bound() {
    let mut config = Config::with_limits(DocumentLimits::custom(64, 100, 1000));
    config.http.max_body_bytes = 10_000;
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &[b' '; 66]),
    );
    assert_eq!(
        (response.status, &response.body["error"]["code"]),
        (413, &json!("ERR_REQUEST_TOO_LARGE"))
    );
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &[b' '; 65]),
    );
    assert_eq!(
        (response.status, &response.body["findings"][0]["code"]),
        (200, &json!("byte-limit"))
    );

    config.http.max_body_bytes = 10;
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &[b' '; 11]),
    );
    assert_eq!(response.status, 413);
    let response = both(
        &config,
        &[VALIDATE_DOCUMENT],
        post("/operations/validate", &[b' '; 10]),
    );
    assert_eq!(response.status, 200);
}

/// B served directly, its policy built over other limits than its service's.
fn serve_b(
    service: &Service,
    policy: &HttpPolicy,
    request: Vec<u8>,
) -> (Result<Served, Stopped>, Response) {
    let listener = http::bind(policy).unwrap();
    let address = listener.local_addr().unwrap();
    let client = thread::spawn(move || {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let _ = stream.write_all(&request);
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        response
    });
    let served = b::http::serve_once(&listener, service, policy, &Cancel::default());
    drop(listener);
    (served, common::parse(&client.join().unwrap()))
}

#[test]
fn a_direct_b_service_bounds_a_larger_policy_by_its_own_limits() {
    let service = Service::new(
        APP_OBI,
        &[VALIDATE_DOCUMENT],
        DocumentLimits::custom(64, 100, 1000),
    )
    .unwrap();
    let policy = HttpPolicy::loopback(&DocumentLimits::ob_default());
    assert!(policy.max_body_bytes > 65);
    let (served, response) = serve_b(&service, &policy, post("/operations/validate", &[b' '; 66]));
    assert_eq!((served, response.status), (Ok(Served { status: 413 }), 413));
    assert_eq!(response.body["error"]["code"], "ERR_REQUEST_TOO_LARGE");
    let (served, response) = serve_b(&service, &policy, post("/operations/validate", &[b' '; 65]));
    assert_eq!((served, response.status), (Ok(Served { status: 200 }), 200));
    assert_eq!(response.body["findings"][0]["code"], "byte-limit");
}

/// A zero poll is refused at once, before any wait for a connection.
#[test]
fn a_zero_poll_is_refused_before_waiting() {
    let mut config = Config::ob_default();
    config.http.accept_timeout = Duration::from_secs(30);
    config.http.poll = Duration::ZERO;
    let started = Instant::now();
    for design in DESIGNS {
        let (served, _) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &Cancel::default(),
            None,
        );
        assert_eq!(
            served,
            Err(ServeError::Stopped(Stopped::Io(ErrorKind::InvalidInput))),
            "{design:?}"
        );
    }
    let service =
        Service::new(APP_OBI, &[VALIDATE_DOCUMENT], DocumentLimits::ob_default()).unwrap();
    let listener = http::bind(&config.http).unwrap();
    let served = b::http::serve_once(&listener, &service, &config.http, &Cancel::default());
    assert_eq!(served, Err(Stopped::Io(ErrorKind::InvalidInput)));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn setup_refusals_open_no_exchange() {
    let config = Config::ob_default();
    let unknown = Implementation {
        operation: "nope",
        ..VALIDATE_DOCUMENT
    };
    for (obi, implementations, code) in [
        (
            &br#"{"openbindings":"0.2.0"}"#[..],
            &[VALIDATE_DOCUMENT][..],
            "ERR_OBI_INVALID",
        ),
        (APP_OBI, &[unknown], "ERR_IMPLEMENTATION_UNKNOWN"),
    ] {
        let outcomes = DESIGNS.map(|design| {
            serve(
                design,
                obi,
                implementations,
                &config,
                &Cancel::default(),
                None,
            )
            .0
        });
        assert_eq!(outcomes[0], outcomes[1]);
        let Err(ServeError::Setup(failure)) = &outcomes[0] else {
            panic!("{:?}", outcomes[0]);
        };
        assert_eq!(failure.code, code);
    }
}

#[test]
fn only_an_ephemeral_loopback_port_is_bound() {
    let mut config = Config::ob_default();
    config.http.bind = "0.0.0.0:0".parse().unwrap();
    assert_eq!(
        http::bind(&config.http).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    config.http.bind = "127.0.0.1:8080".parse().unwrap();
    assert_eq!(
        http::bind(&config.http).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    config.http.bind = "[::1]:0".parse().unwrap();
    // IPv6 loopback is loopback; it may be unavailable, which is not a refusal.
    if let Err(error) = http::bind(&config.http) {
        assert_ne!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn a_host_nobody_calls_stops_at_its_accept_timeout() {
    let mut config = Config::ob_default();
    config.http.accept_timeout = Duration::from_millis(100);
    for design in DESIGNS {
        let (served, _) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &Cancel::default(),
            None,
        );
        assert_eq!(
            served,
            Err(ServeError::Stopped(Stopped::AcceptTimeout)),
            "{design:?}"
        );
    }
}

#[test]
fn a_slow_request_is_answered_408_at_the_io_timeout() {
    let mut config = Config::ob_default();
    config.http.io_timeout = Duration::from_millis(200);
    let partial = b"POST /operations/validate HTTP/1.1\r\nContent-Length: 10\r\n\r\n{".to_vec();
    for design in DESIGNS {
        let (served, response) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &Cancel::default(),
            Some(partial.clone()),
        );
        let response = response.unwrap();
        assert_eq!(
            (served, response.status),
            (Ok(Served { status: 408 }), 408),
            "{design:?}"
        );
        assert_eq!(response.body["error"]["code"], "ERR_REQUEST_TIMEOUT");
    }
}

/// Cancellation while waiting for a connection returns without serving;
/// while a request is arriving it is answered 503; a token cancelled before
/// serving stops the host at once. Each well before any timeout.
#[test]
fn cancellation_stops_a_host_in_a_controlled_way() {
    let mut config = Config::ob_default();
    config.http.accept_timeout = Duration::from_secs(30);
    config.http.io_timeout = Duration::from_secs(30);
    let later = |cancel: &Cancel| {
        let cancel = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            cancel.cancel();
        })
    };
    let partial = b"POST /operations/validate HTTP/1.1\r\n".to_vec();
    for design in DESIGNS {
        let started = Instant::now();
        let cancel = Cancel::default();
        let canceller = later(&cancel);
        let (served, _) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &cancel,
            None,
        );
        canceller.join().unwrap();
        assert_eq!(
            served,
            Err(ServeError::Stopped(Stopped::Cancelled)),
            "{design:?}"
        );

        let cancel = Cancel::default();
        let canceller = later(&cancel);
        let (served, response) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &cancel,
            Some(partial.clone()),
        );
        canceller.join().unwrap();
        let response = response.unwrap();
        assert_eq!(
            (served, response.status),
            (Ok(Served { status: 503 }), 503),
            "{design:?}"
        );
        assert_eq!(response.body["error"]["code"], "ERR_CANCELLED");

        let cancel = Cancel::default();
        cancel.cancel();
        let (served, _) = serve(
            design,
            APP_OBI,
            &[VALIDATE_DOCUMENT],
            &config,
            &cancel,
            None,
        );
        assert_eq!(
            served,
            Err(ServeError::Stopped(Stopped::Cancelled)),
            "{design:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10), "{design:?}");
    }
}
