//! Run the loopback gate as documented in tests/journeys/README.md.
#[path = "journeys/declared.rs"]
mod declared;
#[path = "journeys/descriptions.rs"]
mod descriptions;
#[path = "journeys/dispatch.rs"]
mod dispatch;
#[path = "journeys/frameworks.rs"]
mod frameworks;
#[path = "journeys/http.rs"]
mod http;
#[path = "journeys/invoke_reports.rs"]
mod invoke_reports;
#[path = "journeys/lifecycle.rs"]
mod lifecycle;
#[path = "journeys/maintenance.rs"]
mod maintenance;
#[path = "journeys/media.rs"]
mod media;
#[path = "journeys/openapi.rs"]
mod openapi;
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;
#[path = "journeys/protocol.rs"]
mod protocol;
#[path = "journeys/pull.rs"]
mod pull;
#[path = "journeys/repairs.rs"]
mod repairs;
#[path = "journeys/requests.rs"]
mod requests;
#[path = "journeys/runner.rs"]
mod runner;
#[path = "journeys/security.rs"]
mod security;
