//! Two small suppliers (providers) behind a generic host's pipe
//! contract. Each reads raw standard input, writes its own framing to
//! standard output and exits with its own status. Neither reads an OBI, an
//! operation name or the environment, and neither routes: the trusted host
//! config alone decides which one runs, with which arguments.
pub mod refund;
pub mod validate;
