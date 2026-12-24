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
    /// The origins it is sent to. None where the kind cannot tell.
    pub to: Option<BTreeSet<String>>,
    /// Where a person signs in to get one, and where it is renewed.
    pub signs_in_at: BTreeSet<String>,
}

/// What stored context holds for the calls of a source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The origins that each was given for, by its name.
    pub given: BTreeMap<String, BTreeSet<String>>,
    /// Whether the context also says which server calls go to.
    pub server: bool,
    /// Each choice that calls follow, in words, such as `the login "admin" that
    /// you chose`.
    pub chosen: Vec<String>,
}

/// Two addresses are the same only where all of `exact` is, and `shown` can
/// leave some of it out.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Address {
    pub exact: String,
    /// In words, with what the document's author wrote in quotes.
    pub shown: String,
}

/// Where a call goes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Destination {
    /// The program with this name, and the file that is today, if there is one.
    Program { name: String, file: Option<PathBuf> },
    /// The address, or template of addresses, of a server.
    Address(Address),
    /// The address of a place to sign in.
    SignIn(String),
}
