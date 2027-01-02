//! What a kind can tell of where a source leads, from its data alone.
use crate::text;
use openbindings::JsonRef;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default)]
pub struct Reach {
    /// Where the calls of its bindings go. None where the kind cannot tell. Empty
    /// where they are other operations of the same document, or go nowhere.
    pub to: Option<BTreeSet<Destination>>,
    /// Whether the kind sends a stored credential to no other destination
    /// than the one it was given for, whatever the source says later.
    pub bound: bool,
    /// The name of each credential that its bindings can use, and how it is
    /// sent. None where the kind cannot tell.
    pub credentials: Option<BTreeMap<String, Sent>>,
    /// Whether calls that the kind cannot read are left out of this. `credentials`
    /// is None where one of them is a given binding's.
    pub partial: bool,
}
impl Reach {
    /// Whether `to` has every place where calls go.
    pub fn is_whole(&self) -> bool {
        self.to.is_some() && !self.partial
    }
}

/// How a credential is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// In words, such as `in the header "X-Key"`.
    pub how: String,
    /// What it is, such as an API key. One of another form is another credential.
    pub form: &'static str,
    /// Whether the kind knows this use. Nothing that is stored goes on to a use
    /// that it does not know.
    pub known: bool,
    /// Whether that is in the address, which services often keep.
    pub in_address: bool,
    /// The origins it is sent to. None where the kind cannot tell.
    pub to: Option<BTreeSet<String>>,
    /// Where a person signs in to get one, and where it is renewed.
    pub signs_in_at: BTreeSet<Address>,
    /// The places in the description that should say where a person signs in and
    /// that the kind cannot read. With one, `signs_in_at` need not be complete.
    pub unread_sign_ins: BTreeSet<Address>,
    /// The scopes or roles that some call needs, by their names.
    pub scopes: BTreeSet<String>,
}

/// What stored context holds for the calls of a source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub given: Vec<Given>,
    /// The members that choose among what a source offers, or say where on this
    /// computer it is run. None of them is a credential of a service.
    pub choices: Vec<String>,
    /// Where calls go, if a choice says that.
    pub server: Option<Server>,
    /// Each of `choices` in words, such as `the login "admin" that you chose`.
    /// One that the kind cannot read is told as that. It goes on as it is, so
    /// that the kind refuses the next call too.
    pub chosen: Vec<String>,
    /// The names of the credentials that a chosen login takes, if one is chosen.
    pub login: Option<Vec<String>>,
    /// Whether there is more, which the kind does not know. It is no choice.
    pub unread: bool,
    /// Whether one of `choices` is handed on as it is and can hold a sign-in, as
    /// the environment of a program can.
    pub passed: bool,
}
/// One stored credential, never its value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Given {
    /// Its place in the context, as a JSON Pointer.
    pub at: String,
    pub name: String,
    /// The only origin that it is for. None where no request matches it.
    pub origin: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    At(String),
    /// Its origin depends on what a caller fills in.
    Untold,
}

/// A server that a call can go to with the context that it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadsTo {
    /// None where that is not told.
    pub url: Option<reqwest::Url>,
    /// The context makes it another host or port than the description alone does.
    pub chosen: bool,
}

/// What a kind says of one call, before and after its source or binding changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recalled {
    /// Another request, in the kind's words, such as `now runs "orders remove",
    /// and not "orders list"`. What a document's author wrote is quoted and cut.
    Other(String),
    Same,
    /// The kind cannot tell.
    Untold,
}
/// The data of a source and of one of its bindings.
pub type CallData<'a> = (Option<JsonRef<'a>>, Option<JsonRef<'a>>);

/// Two addresses are the same only where all of `exact` is, and `shown` can
/// leave some of it out.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Address {
    pub exact: String,
    /// The whole address that a call uses which chooses nothing, without what
    /// can be a secret. None where the caller has to give one.
    pub url: Option<String>,
    /// Set for an address that a caller can fill in.
    pub template: Option<Template>,
    /// In words, with what the document's author wrote in quotes.
    pub shown: String,
}

/// Where a call goes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Destination {
    /// The program with this name, the file that is today, if there is one, and the
    /// arguments that the source itself gives it, which can say what it runs.
    Program {
        name: String,
        file: Option<PathBuf>,
        with: Vec<String>,
    },
    /// The address, or template of addresses, of a server.
    Address(Address),
    /// The address of a place to sign in.
    SignIn(Address),
    /// The place in a description of one that the kind cannot read.
    UnreadSignIn(Address),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Template {
    /// With each variable in braces.
    pub url: String,
    /// The origin of one that is relative, where it is known.
    pub base: Option<String>,
    pub variables: Vec<Variable>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Variable {
    pub name: String,
    pub default: Option<String>,
    /// The values it can take. None where it can take any.
    pub values: Option<Vec<String>>,
}

/// A program with the arguments that its source gives it, in words.
pub fn started(name: &str, with: &[String]) -> String {
    let name = text::excerpt(name);
    if with.is_empty() {
        return name;
    }
    const SHOWN: usize = 10;
    let more = with.len().saturating_sub(SHOWN);
    let shown = with.iter().take(SHOWN);
    let mut with: Vec<_> = shown.map(|one| text::excerpt(one)).collect();
    if more > 0 {
        with.push(format!("{} more", text::grouped(more)));
    }
    format!("{name} with {}", text::series(&with, "and"))
}

/// Which file a program is today, in words.
pub fn located(file: Option<&Path>) -> String {
    match file {
        Some(file) => format!("which is {} now", text::visible(&file.to_string_lossy())),
        None => "which ob does not find now".into(),
    }
}

/// A stored choice that a kind cannot read, in words.
pub fn unread_choice(what: &str) -> String {
    format!("a choice of a {what} that ob cannot read, so that calls stop")
}
