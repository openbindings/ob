//! What a kind can tell of where a source leads, from its data alone.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Clone, Debug, Default)]
pub struct Reach {
    /// Where the calls of its bindings go. None where the kind cannot tell.
    pub to: Option<BTreeSet<Destination>>,
    /// Whether the kind sends a stored credential to no other destination
    /// than the one it was given for, whatever the source says later.
    pub bound: bool,
    /// The name of each credential that its bindings can use, and how it is
    /// sent. None where the kind cannot tell.
    pub credentials: Option<BTreeMap<String, Sent>>,
}

/// How a credential is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// In words, such as `in the header "X-Key"`.
    pub how: String,
    /// Whether that is in the address, which services often keep.
    pub in_address: bool,
}

/// Where a call goes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Destination {
    /// The program with this name, and the file that is today, if there is one.
    Program { name: String, file: Option<PathBuf> },
    /// This address, or each that this template can give.
    Address(String),
}
