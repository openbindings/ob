//! [REUSABLE] Design B: the smallest reusable layer over the same SDK. One
//! [`service::Service`] admits the OBI, matches the implementations and
//! resolves operations, once; the CLI and HTTP hosts only translate.
pub mod cli;
pub mod http;
pub mod service;
