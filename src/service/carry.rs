//! What goes on of the context stored for a source when another version of the
//! source takes its place: after any edit of a file, in an update of a registered
//! interface, and with `ob source add --keep-context`. Each thing is used for the
//! new version only after a check of its new use. The kind says how values are
//! sent, and the rule is here.
use super::store::Found;
use crate::{
    kinds::{Destination, Held, Provider, Reach, Server},
    text,
};
use openbindings::JsonRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What is stored for one source, without any credential's value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stored {
    /// None where the kind cannot tell.
    pub held: Option<Held>,
    /// What a person chose for one operation, by its key.
    pub chosen: BTreeMap<String, Option<Held>>,
    /// Where the credentials are that ob can renew, as JSON Pointers.
    pub renews: Vec<String>,
}
impl Stored {
    /// What was found for a source with this data.
    pub fn read(provider: Option<&Provider>, found: &Found, data: Option<JsonRef<'_>>) -> Self {
        let held = |context: &openbindings_context::Context| {
            provider.and_then(|kind| kind.held(context.value().value().view(), data))
        };
        Self {
            held: held(&found.context),
            chosen: (found.choices.iter())
                .map(|(operation, choice)| (operation.clone(), held(choice)))
                .collect(),
            renews: found.renewal_places.clone(),
        }
    }
    /// Whether the kind can tell what it is. Else none of it goes on to another
    /// version: a choice that stayed behind would leave its calls to what
    /// another credential allows.
    pub fn is_known(&self) -> bool {
        self.held.is_some() && self.chosen.values().all(Option::is_some)
    }
    /// The name of each credential.
    fn names(&self) -> BTreeSet<&str> {
        let held = self.chosen.values().chain([&self.held]).flatten();
        held.flat_map(|held| held.given.iter().map(|one| &*one.name))
            .collect()
    }
    /// Whether there is something for the source that the kind knows.
    pub fn is_any(&self) -> bool {
        (self.held.as_ref())
            .is_some_and(|held| !held.unread || !held.given.is_empty() || !held.choices.is_empty())
    }
    /// Whether what is left is a choice of a login or of a server, and no
    /// credential. A program's environment can hold one.
    pub fn only_chooses(&self) -> bool {
        (self.held.as_ref()).is_some_and(|held| {
            held.given.is_empty() && !held.unread && (held.login.is_some() || held.server.is_some())
        })
    }
}

/// What becomes of all that is stored for a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    /// The source is what it was, and so is its entry.
    Same,
    /// The source changed, and what passes the check goes on with it.
    Checked,
    /// The kind cannot tell how one version or the other sends a credential, so
    /// none goes on. What a person chose does.
    Untold,
    /// The kind does not keep what is stored to one place, and the source leads
    /// to another now, or to one that the kind cannot tell.
    Unbound,
    OtherKind,
    NoSource,
    /// Nothing is stored for the source as it was, and something is for what
    /// it becomes: this was a version before.
    Again,
}
impl Fate {
    pub fn goes_on(self) -> bool {
        matches!(self, Self::Same | Self::Checked | Self::Again)
    }
}

/// Why a stored credential does not go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// It would now be sent in an address, and was not.
    InAddress,
    /// A person signs in for it at another place.
    OtherSignIn,
    /// The description says it in a place that cannot be read, so that ob cannot
    /// tell whether it is the same.
    UntoldSignIn,
    /// It is another form of credential now, such as a token.
    OtherForm(&'static str),
    /// No call asks for one with this name.
    Unasked,
    /// No call goes to its origin.
    Uncalled,
    /// The servers depend on what a caller fills in, and the kind does not bind
    /// it to the origin it was given for.
    Untold,
    /// The kind cannot tell how it would be sent.
    Unread,
    /// The version before did not use it, so that nothing tells what for it
    /// was given.
    Unknown,
}
impl Why {
    /// In words, after "is not used: ".
    pub fn said(&self) -> String {
        match self {
            Self::InAddress => {
                "it would be sent in an address, which services often keep".to_owned()
            }
            Self::OtherSignIn => "people sign in for it at another place now".into(),
            Self::UntoldSignIn => {
                "ob cannot tell whether people sign in for it at the same place".into()
            }
            Self::OtherForm(form) => format!("the source asks for {form} there now"),
            Self::Unasked => "no call asks for it now".into(),
            Self::Uncalled => "calls go to other servers now".into(),
            Self::Untold => "ob cannot tell where it would be sent".into(),
            Self::Unread => HOW.into(),
            Self::Unknown => {
                "the version before did not use it, and ob cannot tell what it is for".into()
            }
        }
    }
}
const HOW: &str = "ob cannot tell whether it would be sent in an address";
/// A stored credential, and why it stays behind, if it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Credential {
    pub at: String,
    pub name: String,
    pub origin: Option<String>,
    pub not: Option<Why>,
}
impl Credential {
    fn shown(&self, alike: &text::Alike<&str>) -> String {
        let name = text::excerpt(&text::login_name(&self.name));
        let name = name + alike.mark(&self.name);
        match &self.origin {
            Some(origin) => format!("{name} for {}", text::visible(origin)),
            None => name,
        }
    }
}

/// The scopes that calls with a credential need now and did not, or no longer do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scopes {
    pub credential: String,
    pub more: Vec<String>,
    pub fewer: Vec<String>,
}
impl Scopes {
    /// In words. Each scope is named, since any of them can be the one that
    /// matters.
    pub fn said(&self, source: &str, alike: &text::Alike<&str>) -> String {
        let of = |names: &[String]| {
            let shown: Vec<_> = names.iter().map(|name| text::excerpt(name)).collect();
            let one = if names.len() == 1 { "scope" } else { "scopes" };
            format!("the {one} {}", text::series(&shown, "and"))
        };
        let what = match (&self.more[..], &self.fewer[..]) {
            (more, []) => format!("need {} now", of(more)),
            ([], fewer) => format!("no longer need {}", of(fewer)),
            (more, fewer) => format!("need {} now, and no longer {}", of(more), of(fewer)),
        };
        let credential = text::excerpt(&text::login_name(&self.credential));
        let credential = credential + alike.mark(&self.credential);
        let source = text::excerpt(source);
        format!("calls with {credential} of the source {source} {what}")
    }
}

/// What is stored for the new entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Keep {
    /// The places in the context that go on, as JSON Pointers.
    pub places: Vec<String>,
    /// The operations whose own choices go on, each with its key now.
    pub choices: BTreeMap<String, String>,
    pub renewals: bool,
}

impl Keep {
    /// What is left of a record.
    pub fn of(&self, found: &Found) -> super::Result<Found> {
        Ok(Found {
            context: super::context::only(&found.context, &self.places)?,
            choices: (self.choices.iter())
                .filter_map(|(was, is)| Some((is.clone(), found.choices.get(was)?.clone())))
                .collect(),
            renewal_places: (found.renewal_places.iter())
                .filter(|at| self.renews(at))
                .cloned()
                .collect(),
            left: vec![],
            given: found.given.clone(),
        })
    }
    /// Whether what renews the credential at this place goes on.
    pub fn renews(&self, at: &str) -> bool {
        let within = |place: &String| {
            at.strip_prefix(&**place)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        self.renewals && self.places.iter().any(within)
    }
}

/// What the rule compares of the version of a source that something was stored
/// for. A record keeps it, so that a later version can be checked without the
/// one before. It holds no value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Terms {
    kind: String,
    /// Where calls go. Only of a kind that can send a credential to any of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<BTreeSet<String>>,
    /// How each credential is used, by its name. None where the kind cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credentials: Option<BTreeMap<String, Use>>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Use {
    form: String,
    in_address: bool,
    signs_in_at: BTreeSet<String>,
    unread_sign_ins: BTreeSet<String>,
}
impl Use {
    fn of(sent: &crate::kinds::Sent) -> Self {
        let exact = |all: &BTreeSet<crate::kinds::Address>| {
            all.iter().map(|address| address.exact.clone()).collect()
        };
        Self {
            form: sent.form.to_owned(),
            in_address: sent.in_address,
            signs_in_at: exact(&sent.signs_in_at),
            unread_sign_ins: exact(&sent.unread_sign_ins),
        }
    }
}
impl Terms {
    pub fn of(kind: &str, reach: &Reach) -> Self {
        let to = reach.to.as_ref().filter(|_| !reach.bound);
        Self {
            kind: kind.to_owned(),
            to: to.and_then(|all| all.iter().map(exactly).collect()),
            credentials: (reach.credentials.as_ref()).map(|all| {
                let of = |(name, sent): (&String, _)| (name.clone(), Use::of(sent));
                all.iter().map(of).collect()
            }),
        }
    }
    /// The part that is about what is stored.
    pub fn only(mut self, stored: &Stored) -> Self {
        let names = stored.names();
        if let Some(all) = &mut self.credentials {
            all.retain(|name, _| names.contains(&**name));
        }
        self
    }
}
/// A destination, to compare. None for one that has no exact text.
fn exactly(to: &Destination) -> Option<String> {
    let parts = match to {
        Destination::Program { name, file, with } => {
            let file = match file {
                Some(file) => Some(file.to_str()?),
                None => None,
            };
            serde_json::to_string(&("program", name, file, with))
        }
        Destination::Address(at) => serde_json::to_string(&("address", &at.exact)),
        Destination::SignIn(at) => serde_json::to_string(&("sign-in", &at.exact)),
        Destination::UnreadSignIn(at) => serde_json::to_string(&("unread", &at.exact)),
    };
    parts.ok()
}

/// Whether a call that `was` made and one that `is` makes go to the same servers or
/// to the same program. Each is a source, with the data of one of its bindings, or
/// of all of them with None. False where the kind cannot tell.
pub(crate) fn same_recipients(
    was: (&openbindings::Source, Option<JsonRef<'_>>),
    is: (&openbindings::Source, Option<JsonRef<'_>>),
) -> bool {
    let builtins = crate::installed_kinds::builtins();
    let of = |(source, binding): (&openbindings::Source, Option<JsonRef<'_>>)| {
        let provider = builtins.for_invoke(&source.kind())?;
        let binding = binding.as_ref().map(std::slice::from_ref);
        let reach = provider.reach(source.value().get("data"), binding);
        let to = reach.to.as_ref().filter(|_| reach.is_whole())?;
        (to.iter())
            // The place to sign in has a rule of its own.
            .filter(|to| matches!(to, Destination::Program { .. } | Destination::Address(_)))
            .map(recipient)
            .collect::<Option<BTreeSet<_>>>()
    };
    // None at all tells nothing.
    was.0.kind() == is.0.kind() && of(was).is_some_and(|was| !was.is_empty() && of(is) == Some(was))
}
/// The server of an address, or the program, to compare. None where the description
/// alone does not tell the server.
fn recipient(to: &Destination) -> Option<String> {
    let Destination::Address(at) = to else {
        return exactly(to);
    };
    match (&at.template, &at.url) {
        (Some(template), _) => {
            let is_whole = template.base.is_some() || template.url.contains("://");
            is_whole.then(|| exactly(to))?
        }
        (None, Some(url)) => {
            let url = reqwest::Url::parse(url).ok()?;
            url.has_host().then(|| url.origin().ascii_serialization())
        }
        (None, None) => None,
    }
}

/// One version of a source: its kind, its data, and what the kind tells of it.
#[derive(Clone, Copy)]
pub(crate) struct Side<'a> {
    pub kind: &'a str,
    pub data: Option<JsonRef<'a>>,
    pub reach: &'a Reach,
}
/// From one version of a source to the next.
#[derive(Clone, Debug)]
pub(crate) struct Passage {
    pub fate: Fate,
    was: Terms,
    is: Reach,
    /// The operations whose calls used the source, by their keys, each with its
    /// key now. None where none of its calls does any more.
    pub follows: BTreeMap<String, Option<String>>,
    /// Whether what renews a credential goes on with it.
    pub renews: bool,
}
impl Passage {
    pub fn new(
        was: Side<'_>,
        is: Option<Side<'_>>,
        follows: BTreeMap<String, Option<String>>,
    ) -> Self {
        Self {
            fate: fate(was, is),
            was: Terms::of(was.kind, was.reach),
            is: is.map(|is| is.reach.clone()).unwrap_or_default(),
            follows,
            renews: true,
        }
    }
    /// From a version that is only known by its terms to another one. Each
    /// operation has the key that it had.
    pub fn since(was: Terms, is: Side<'_>, stored: &Stored) -> Self {
        let keys = stored.chosen.keys();
        Self {
            fate: changed(&was, is),
            was,
            is: is.reach.clone(),
            follows: keys.map(|key| (key.clone(), Some(key.clone()))).collect(),
            renews: true,
        }
    }

    /// The key now of an operation that still calls the source.
    pub fn now(&self, operation: &str) -> Option<&str> {
        self.follows.get(operation)?.as_deref()
    }

    /// Whether there is something to do for what is stored. Where ob cannot
    /// tell what that is, whether there can be.
    #[cfg(test)]
    pub fn touches(&self, stored: Option<&Stored>) -> bool {
        match stored {
            Some(stored) => self.keep(stored).is_some(),
            None if self.fate == Fate::Same => {
                let as_before = |(was, is): (&String, &Option<String>)| is.as_ref() == Some(was);
                let names = self.is.credentials.iter().flat_map(BTreeMap::keys);
                !self.follows.iter().all(as_before)
                    || names
                        .into_iter()
                        .any(|name| self.not(name, None, None).is_some())
            }
            None => matches!(self.fate, Fate::Checked | Fate::Untold),
        }
    }

    /// Each stored credential, checked against its new use.
    pub fn credentials(&self, stored: &Stored) -> Vec<Credential> {
        let Some(held) = (stored.held.as_ref())
            .filter(|_| !matches!(self.fate, Fate::Checked | Fate::Untold) || stored.is_known())
        else {
            return vec![];
        };
        let servers = self.servers(stored);
        (held.given.iter())
            .map(|given| Credential {
                at: given.at.clone(),
                name: given.name.clone(),
                origin: given.origin.clone(),
                not: match self.fate {
                    Fate::Checked | Fate::Same => {
                        self.not(&given.name, given.origin.as_deref(), servers.as_ref())
                    }
                    Fate::Untold => Some(Why::Unread),
                    _ => None,
                },
            })
            .collect()
    }

    /// Where calls go that follow a stored choice of a server. None where that
    /// depends on what a caller fills in.
    fn servers(&self, stored: &Stored) -> Option<BTreeSet<String>> {
        let chosen = (stored.chosen.iter())
            .filter(|(operation, _)| self.now(operation).is_some())
            .map(|(_, held)| held);
        (chosen.chain([&stored.held]).flatten())
            .filter_map(|held| held.server.as_ref())
            .map(|server| match server {
                Server::At(origin) => Some(origin.clone()),
                Server::Untold => None,
            })
            .collect()
    }

    fn not(
        &self,
        name: &str,
        origin: Option<&str>,
        servers: Option<&BTreeSet<String>>,
    ) -> Option<Why> {
        let was = (self.was.credentials.as_ref()).and_then(|all| all.get(name));
        let is = (self.is.credentials.as_ref()).and_then(|all| all.get(name));
        if self.fate == Fate::Same {
            // The entry is the same, and only a binding can use it differently.
            return (was.is_none() && is.is_some_and(|is| is.in_address)).then_some(Why::InAddress);
        }
        let Some(is) = is else {
            return Some(match self.is.partial {
                true => Why::Untold,
                false => Why::Unasked,
            });
        };
        // Its use is not known, so that nothing tells whether it is the same, also
        // where the one before had none that is known.
        if !is.known {
            return Some(Why::OtherForm(is.form));
        }
        if is.in_address && !was.is_some_and(|was| was.in_address) {
            return Some(Why::InAddress);
        }
        let Some(was) = was else {
            return Some(Why::Unknown);
        };
        // Before the places to sign in, since another form can also have none, or
        // others.
        if was.form != is.form {
            return Some(Why::OtherForm(is.form));
        }
        let now = Use::of(is);
        if was.signs_in_at != now.signs_in_at || was.unread_sign_ins != now.unread_sign_ins {
            let told = was.unread_sign_ins.is_empty() && is.unread_sign_ins.is_empty();
            return Some(match told {
                true => Why::OtherSignIn,
                false => Why::UntoldSignIn,
            });
        }
        let Some(origin) = origin else {
            return Some(Why::Uncalled);
        };
        match (&is.to, servers) {
            (Some(to), Some(servers)) => {
                (!to.contains(origin) && !servers.contains(origin)).then_some(Why::Uncalled)
            }
            // The servers depend on what a caller fills in, so ob cannot list
            // them. The credential goes on only because the kind binds it to
            // the origin it was given for, and sends it to no other.
            _ if self.is.bound => None,
            // A kind that does not bind it can send it anywhere.
            _ => Some(Why::Untold),
        }
    }

    /// What goes on to the new entry. None where that is nothing, and where the
    /// entry is the same and nothing in it changes.
    pub fn keep(&self, stored: &Stored) -> Option<Keep> {
        match self.fate {
            Fate::Same => {}
            Fate::Checked | Fate::Untold if stored.is_known() => {}
            _ => return None,
        }
        let checked = self.credentials(stored);
        let choices: BTreeMap<_, _> = (stored.chosen.keys())
            .filter_map(|was| Some((was.clone(), self.now(was)?.to_owned())))
            .collect();
        if self.fate == Fate::Same
            && checked.iter().all(|one| one.not.is_none())
            && choices.len() == stored.chosen.len()
            && choices.iter().all(|(was, is)| was == is)
        {
            return None;
        }
        let places = match &stored.held {
            // The entry is the same, and only what one operation chose is not.
            _ if self.fate == Fate::Same && checked.iter().all(|one| one.not.is_none()) => {
                vec![String::new()]
            }
            None => vec![],
            Some(held) => (checked.into_iter())
                .filter(|one| one.not.is_none())
                .map(|one| one.at)
                .chain(held.choices.iter().cloned())
                .collect(),
        };
        let keep = Keep {
            places,
            choices,
            renewals: self.renews,
        };
        (self.fate == Fate::Same || !keep.places.is_empty() || !keep.choices.is_empty())
            .then_some(keep)
    }
}

/// The credentials of these names whose calls need other scopes in the second
/// version than in the first. That keeps none of them back: the service decides
/// what a token is good for.
pub(crate) fn scopes<'a>(
    (was, is): (&Reach, &Reach),
    names: impl IntoIterator<Item = &'a str>,
) -> Vec<Scopes> {
    let of = |reach: &Reach, name: &str| {
        let sent = reach.credentials.as_ref()?.get(name)?;
        Some(sent.scopes.clone())
    };
    let names: BTreeSet<_> = names.into_iter().collect();
    (names.into_iter())
        .filter_map(|name| {
            let (was, is) = (of(was, name)?, of(is, name)?);
            (was != is).then(|| Scopes {
                credential: name.to_owned(),
                more: is.difference(&was).cloned().collect(),
                fewer: was.difference(&is).cloned().collect(),
            })
        })
        .collect()
}

/// What does not go on, and why: a credential, or all that is stored.
pub(crate) type Left = (Option<String>, String);

/// What does not go on of what is stored, and why, in words. Each names its
/// credential, or none where it is about all that is stored.
pub(crate) fn left(fate: Fate, stored: Option<&Stored>, credentials: &[Credential]) -> Vec<Left> {
    let whole = match fate {
        Fate::Untold if stored.is_none_or(|it| !it.is_known()) => HOW,
        Fate::Unbound => "ob cannot tell whether it would go where it did, and nowhere else",
        Fate::OtherKind => "the source has another kind",
        Fate::NoSource => "the source is gone",
        Fate::Checked if stored.is_some_and(|it| !it.is_known()) => UNREAD,
        Fate::Checked | Fate::Untold if stored.is_some_and(|it| !it.is_any()) => UNREAD,
        Fate::Same | Fate::Checked | Fate::Untold | Fate::Again => "",
    };
    if !whole.is_empty() {
        return vec![(None, whole.to_owned())];
    }
    // The same entry stays whole, unless something of it does not go on.
    let is_whole =
        matches!(fate, Fate::Same | Fate::Again) && credentials.iter().all(|one| one.not.is_none());
    let more = (stored.and_then(|stored| stored.held.as_ref()))
        .filter(|held| held.unread && !is_whole)
        .map(|_| "under a name that ob does not know".to_owned());
    let unread = more.map(|more| (Some(more), UNREAD.to_owned()));
    if let [first, rest @ ..] = credentials
        && let Some(why) = &first.not
        && rest.iter().all(|one| one.not == first.not)
    {
        return [(None, why.said())].into_iter().chain(unread).collect();
    }
    let alike = text::Alike::logins(credentials.iter().map(|one| one.name.as_str()));
    (credentials.iter())
        .filter_map(|one| Some((Some(one.shown(&alike)), one.not.as_ref()?.said())))
        .chain(unread)
        .collect()
}
const UNREAD: &str = "ob cannot tell what it is";

fn fate(was: Side<'_>, is: Option<Side<'_>>) -> Fate {
    let Some(is) = is else {
        return Fate::NoSource;
    };
    match was.kind == is.kind && same(was.data, is.data) {
        true => Fate::Same,
        false => changed(&Terms::of(was.kind, was.reach), is),
    }
}
fn changed(was: &Terms, is: Side<'_>) -> Fate {
    if was.kind != is.kind {
        return Fate::OtherKind;
    }
    if !is.reach.bound {
        // It goes to a program on this computer, and only that says where.
        return match (&was.to, Terms::of(is.kind, is.reach).to) {
            (Some(was), Some(is)) if *was == is => Fate::Checked,
            _ => Fate::Unbound,
        };
    }
    match (&was.credentials, &is.reach.credentials) {
        (Some(_), Some(_)) => Fate::Checked,
        _ => Fate::Untold,
    }
}

/// Whether two values are the same one, however each is written.
pub(crate) fn same(one: Option<JsonRef<'_>>, other: Option<JsonRef<'_>>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => {
            one.text() == other.text()
                || one.to_owned().semantic_eq(&other.to_owned()) == Some(true)
        }
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installed_kinds::builtins;
    use openbindings::JsonValue;
    use openbindings_openapi::{KIND_20, KIND_30, KIND_31, KIND_32};
    use serde_json::{Map, Value, json};

    const INCOMPLETE: &str = "an incompletely described login";

    /// An OpenAPI source of one call to `https://a.test`, with these logins, each
    /// of them enough for it.
    fn source(version: &str, logins: &[(&str, Value)]) -> Value {
        let any: Vec<_> = logins.iter().map(|(name, _)| json!({*name: []})).collect();
        let logins: Map<_, _> = (logins.iter())
            .map(|(name, login)| ((*name).to_owned(), login.clone()))
            .collect();
        let mut document = json!({
            "info": {"title": "t", "version": "1"}, "security": any,
            "paths": {"/a": {"get": {"responses": {"200": {"description": "ok"}}}}}
        });
        if version == "2.0" {
            document["swagger"] = json!(version);
            document["host"] = json!("a.test");
            document["schemes"] = json!(["https"]);
            document["securityDefinitions"] = json!(logins);
        } else {
            document["openapi"] = json!(version);
            document["servers"] = json!([{"url": "https://a.test"}]);
            document["components"] = json!({"securitySchemes": logins});
        }
        json!({"document": document})
    }

    /// Of each edition: its number, logins that are sound, and logins that lack
    /// what a request needs.
    fn editions() -> Vec<(&'static str, Vec<Value>, Vec<Value>)> {
        let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
        let broken = [
            json!({"type": "apiKey", "name": "X-Key"}),
            json!({"in": "header", "name": "X-Key"}),
        ];
        let flow = json!({"tokenUrl": "https://login.test/t", "scopes": {}});
        let mut application = flow.clone();
        application["type"] = json!("oauth2");
        application["flow"] = json!("application");
        let sound = vec![key.clone(), json!({"type": "basic"}), application];
        let mut all = vec![("2.0", sound, broken.to_vec())];
        for version in ["3.0.4", "3.1.2", "3.2.0"] {
            let sound = vec![
                key.clone(),
                json!({"type": "http", "scheme": "basic"}),
                json!({"type": "http", "scheme": "bearer"}),
                json!({"type": "oauth2", "flows": {"clientCredentials": flow}}),
                json!({"type": "openIdConnect", "openIdConnectUrl": "https://login.test/c"}),
            ];
            let mut broken = broken.to_vec();
            broken.push(json!({"type": "http"}));
            broken.push(json!({"$ref": "#/components/securitySchemes/gone"}));
            all.push((version, sound, broken));
        }
        all
    }

    fn kind(source: &JsonValue) -> &'static str {
        let source: Value = serde_json::from_str(&source.view().text()).unwrap();
        match source["document"]["openapi"].as_str() {
            None => KIND_20,
            Some("3.0.4") => KIND_30,
            Some("3.1.2") => KIND_31,
            Some(_) => KIND_32,
        }
    }

    fn reach(source: &JsonValue) -> Reach {
        let binding = json!({"path": "/a", "method": "get"});
        let binding = JsonValue::from_serializable(&binding).unwrap();
        let kinds = builtins();
        let openapi = kinds.get(kind(source)).unwrap();
        openapi.reach(Some(source.view()), Some(&[binding.view()]))
    }

    fn sent(source: &Value) -> BTreeMap<String, crate::kinds::Sent> {
        let source = JsonValue::from_serializable(source).unwrap();
        reach(&source).credentials.unwrap()
    }

    /// Why what is stored for the login "login" does not go on.
    fn not(was: &Value, is: &Value) -> Option<Why> {
        let [was, is] = [was, is].map(|it| JsonValue::from_serializable(it).unwrap());
        let (before, now) = (reach(&was), reach(&is));
        let [before, now] = [(&was, &before), (&is, &now)].map(|(source, reach)| Side {
            kind: kind(source),
            data: Some(source.view()),
            reach,
        });
        let passage = Passage::new(before, Some(now), BTreeMap::new());
        assert_eq!(passage.fate, Fate::Checked);
        let context = json!({"credentials": {"https://a.test": {"login": "s-1"}}});
        let context = JsonValue::from_serializable(&context).unwrap();
        let kinds = builtins();
        let openapi = kinds.get(kind(&was)).unwrap();
        let stored = Stored {
            held: openapi.held(context.view(), Some(was.view())),
            ..Stored::default()
        };
        let credentials = passage.credentials(&stored);
        assert_eq!(credentials.len(), 1);
        credentials[0].not.clone()
    }

    /// A credential stays behind where its login becomes incomplete. One that is
    /// stored for an incomplete login stays behind where that becomes sound, since
    /// the login can have moved in between.
    #[test]
    fn no_credential_goes_through_an_incomplete_login() {
        for (version, sound, incomplete) in editions() {
            let of = |login: &Value| source(version, &[("login", login.clone())]);
            for login in &sound {
                // The control: nothing else keeps it from going on.
                let mut later = of(login);
                later["document"]["info"]["version"] = json!("2");
                assert_eq!(not(&of(login), &later), None, "{version} {login}");
                let moved = (login.to_string())
                    .replace("login.test", "other.test")
                    .replace("X-Key", "X-Other");
                let moved = of(&serde_json::from_str(&moved).unwrap());
                let form = sent(&moved)["login"].form;
                for broken in &incomplete {
                    let said = format!("{version} {login} {broken}");
                    let broken = of(broken);
                    let why = not(&of(login), &broken);
                    assert_eq!(why, Some(Why::OtherForm(INCOMPLETE)), "{said}");
                    // Also to the very login that it was before.
                    for sound in [&moved, &of(login)] {
                        let why = not(&broken, sound);
                        assert_eq!(why, Some(Why::OtherForm(form)), "{said}");
                    }
                }
            }
        }
    }

    /// Nothing goes on to a login whose use ob does not know, also not from the
    /// same one. The entry has to change for that: one that is the same keeps
    /// what is stored for it.
    #[test]
    fn no_credential_goes_on_to_a_use_that_is_not_known() {
        for (version, sound, mut unknown) in editions() {
            let of = |login: &Value| source(version, &[("login", login.clone())]);
            unknown.push(json!({"type": "later"}));
            for is in &unknown {
                let now = of(is);
                let sent = &sent(&now)["login"];
                assert!(!sent.known, "{version} {is}");
                for was in sound.iter().chain(&unknown) {
                    let mut was = of(was);
                    was["document"]["info"]["version"] = json!("0");
                    let why = not(&was, &now);
                    assert_eq!(why, Some(Why::OtherForm(sent.form)), "{version} {was} {is}");
                }
                let now = JsonValue::from_serializable(&now).unwrap();
                let reach = reach(&now);
                let [was, is] = [(); 2].map(|()| Side {
                    kind: kind(&now),
                    data: Some(now.view()),
                    reach: &reach,
                });
                let passage = Passage::new(was, Some(is), BTreeMap::new());
                assert_eq!(passage.fate, Fate::Same);
                assert_eq!(passage.not("login", Some("https://a.test"), None), None);
            }
        }
    }

    /// A sound login beside an incomplete one goes on, and only to the use that
    /// it had.
    #[test]
    fn a_sound_login_goes_on_beside_an_incomplete_one() {
        for (version, sound, incomplete) in editions() {
            for (login, broken) in sound
                .iter()
                .flat_map(|it| incomplete.iter().map(move |no| (it, no)))
            {
                let said = format!("{version} {login} {broken}");
                let was = source(version, &[("login", login.clone())]);
                let beside =
                    |login: Value| source(version, &[("broken", broken.clone()), ("login", login)]);
                assert_eq!(not(&was, &beside(login.clone())), None, "{said}");
                let mut elsewhere = beside(login.clone());
                let moved = match version {
                    "2.0" => ("host", json!("b.test")),
                    _ => ("servers", json!([{"url": "https://b.test"}])),
                };
                elsewhere["document"][moved.0] = moved.1;
                assert_eq!(not(&was, &elsewhere), Some(Why::Uncalled), "{said}");
                let query = json!({"type": "apiKey", "in": "query", "name": "key"});
                assert_eq!(not(&was, &beside(query)), Some(Why::InAddress), "{said}");
                let login = login.to_string();
                if login.contains("login.test") {
                    let other = login.replace("login.test", "other.test");
                    let other = beside(serde_json::from_str(&other).unwrap());
                    assert_eq!(not(&was, &other), Some(Why::OtherSignIn), "{said}");
                }
            }
        }
    }

    /// An incomplete login takes nothing from what ob tells of a sound one.
    #[test]
    fn a_sound_login_is_told_beside_an_incomplete_one() {
        for (version, sound, incomplete) in editions() {
            for login in sound {
                let login = [("login", login)];
                let alone = sent(&source(version, &login));
                for broken in &incomplete {
                    let [login] = login.clone();
                    let mut both = sent(&source(version, &[("broken", broken.clone()), login]));
                    let broken = both.remove("broken").unwrap();
                    assert_eq!((broken.form, broken.in_address), (INCOMPLETE, false));
                    assert_eq!(both, alone, "{version}");
                }
            }
        }
    }

    /// The address of an OpenID Connect login is where a person signs in.
    #[test]
    fn a_token_stays_behind_where_the_address_of_its_login_changes() {
        for version in ["3.0.4", "3.1.2", "3.2.0"] {
            let of = |login: Value| source(version, &[("login", login)]);
            let at = |url: &str| of(json!({"type": "openIdConnect", "openIdConnectUrl": url}));
            let (one, other) = (at("https://login.test/c"), at("https://other.test/c"));
            let unreadable = of(json!({"type": "openIdConnect"}));
            assert_eq!(not(&one, &other), Some(Why::OtherSignIn));
            assert_eq!(not(&one, &unreadable), Some(Why::UntoldSignIn));
            assert_eq!(not(&unreadable, &other), Some(Why::UntoldSignIn));
        }
    }
}
