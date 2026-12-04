//! Run the loopback gate as documented in tests/journeys/README.md.
#[path = "journeys/descriptions.rs"]
mod descriptions;
#[path = "journeys/frameworks.rs"]
mod frameworks;
#[path = "journeys/http.rs"]
mod http;
#[path = "journeys/known_failures.rs"]
mod known_failures;
#[path = "journeys/lifecycle.rs"]
mod lifecycle;
#[path = "journeys/media.rs"]
mod media;
#[path = "journeys/openapi.rs"]
mod openapi;
#[path = "journeys/protocol.rs"]
mod protocol;
#[path = "journeys/pull.rs"]
mod pull;
#[path = "journeys/runner.rs"]
mod runner;
#[path = "journeys/security.rs"]
mod security;
