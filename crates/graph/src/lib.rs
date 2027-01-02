//! The rules of the kind `local.operation-graph.r1`: an operation that is made
//! of other operations of the same document, and of the edges between them.
//!
//! [`Graph::read`] reads a binding's data. [`look`] goes through that graph and
//! every graph within it, asks the host's [`Suppliers`] who carries out each
//! node, and refuses what cannot work. [`run`] makes the calls through the
//! host's [`Calls`]. Nothing here knows how a call reaches its supplier. The
//! comments cite the Operation Graph rules by number, such as OG-010.
//! Use the exact identifier in [`KIND`] to select this implementation.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
mod graph;
mod look;
mod places;
mod report;
mod run;
pub use graph::{Distribution, Graph, Node};
pub use look::{
    Complete, Found, Gives, Known, Limits, Nest, Often, Supplier, Suppliers, Takes, Unsaid, look,
    look_with_input,
};
pub use report::{Cause, Count, Ending, Needs, Outcome, Report, Stop};
pub use run::{Calls, Input, Ledger, Pace, Tells, WaitLimit, run};

pub const KIND: &str = "local.operation-graph.r1";
/// The code of a run that failed. The kind's text names it (OG-034), so it stays the
/// same while the kind itself still has a name of `ob`'s own.
pub const FAILED: &str = "openbindings.operation-graph.failed";
/// The ends of a graph, as an edge names them.
pub const INPUT: &str = "$input";
pub const OUTPUT: &str = "$output";
