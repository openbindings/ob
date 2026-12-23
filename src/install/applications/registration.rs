//! What registering an application records, and what follows from it. Values
//! alone: nothing here reads a file, takes a lock, asks anyone, or knows how
//! a runtime names an application or where it keeps one.
use openbindings::ConformantDocument;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The facts of one registration. The runtime states each of them, apart
/// from what the document says of itself, which is only its [Claims].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Registration {
    /// Given once and to no other registration, one of the same name later
    /// included, so what is stored for one is never another's.
    pub id: String,
    pub name: String,
    pub claims: Claims,
    pub origin: Origin,
    /// The fingerprint of the document's exact bytes ([fingerprint]).
    pub digest: String,
    /// When it was registered, in UTC (RFC 3339).
    pub registered: String,
}
impl Registration {
    pub fn new(
        id: String,
        name: String,
        document: &ConformantDocument,
        origin: Origin,
        registered: String,
    ) -> Self {
        Self {
            id,
            name,
            claims: Claims::of(document),
            origin,
            digest: fingerprint(&document.as_bytes()),
            registered,
        }
    }
    /// Whether `bytes` are the document that was registered.
    pub fn is_of(&self, bytes: &[u8]) -> bool {
        fingerprint(bytes) == self.digest
    }
}

/// What a document calls itself. Nobody has confirmed it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Claims {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}
impl Claims {
    /// As much of each as a list can use; the document keeps the whole.
    const CHARACTERS: usize = 200;
    pub fn of(document: &ConformantDocument) -> Self {
        let kept = |text: &str| match text.char_indices().nth(Self::CHARACTERS) {
            Some((end, _)) => format!("{}...", &text[..end]),
            None => text.to_owned(),
        };
        Self {
            name: document.name().map(|name| kept(&name)),
            version: document.version().map(|version| kept(&version)),
        }
    }
}

/// Where the document came from, as the one that read it states. Every origin
/// says who vouches for the document, so one that nobody can tell has no
/// place here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Origin {
    /// A file of the person who registered it.
    File { location: String },
    /// Fetched from an address, without the parts that can hold a secret.
    Url {
        location: String,
        /// The address that answered, where a redirect led to another one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        served_by: Option<String>,
        /// Whether the address had a query, so that this one alone may lead
        /// to another document.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shortened: bool,
    },
    /// It came inside a distribution of ob, under this name. The digest that
    /// it shipped is the registration's.
    Bundled { name: String, distribution: String },
    /// Given as bytes by the person who registered it, from a pipe or a
    /// device.
    Piped,
    /// The text of a call to the runtime. Whoever made the call may be an
    /// application, so no person has vouched for it.
    Supplied,
}
impl Origin {
    /// Whether the runtime fetched the document from an address. Saving it
    /// changes nothing of that, so what a runtime asks before it uses a
    /// fetched document it asks of a saved one. Bytes the person piped in are
    /// theirs to vouch for, as they are in a call that reads them.
    pub fn fetched(&self) -> bool {
        matches!(self, Self::Url { .. })
    }
    /// Whether the runtime asks before it starts a program that the document
    /// names, since nobody here chose the document by its content.
    pub fn asks_first(&self) -> bool {
        match self {
            Self::Url { .. } | Self::Supplied => true,
            Self::File { .. } | Self::Bundled { .. } | Self::Piped => false,
        }
    }
}

/// The fingerprint of a document's exact bytes.
pub(crate) fn fingerprint(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> ConformantDocument {
        openbindings::validate_document(text)
            .unwrap()
            .conformant()
            .unwrap()
    }

    #[test]
    fn a_registration_holds_to_the_exact_bytes_and_keeps_claims_apart() {
        let text = r#"{ "openbindings": "0.2.0", "name": "Tasks", "operations": {} }"#;
        let origin = Origin::Url {
            location: "https://a.test/x".into(),
            served_by: Some("https://b.test/x".into()),
            shortened: true,
        };
        let made = Registration::new(
            "1".into(),
            "acme".into(),
            &document(text),
            origin,
            "2026-12-23T00:00:00Z".into(),
        );
        assert!(made.is_of(text.as_bytes()));
        assert!(!made.is_of(text.replace(' ', "").as_bytes()));
        assert_eq!(made.name, "acme");
        assert_eq!(made.claims.name.as_deref(), Some("Tasks"));
        assert_eq!(made.claims.version, None);
        let saved = serde_json::to_string(&made).unwrap();
        assert_eq!(
            serde_json::from_str::<Registration>(&saved).unwrap(),
            made,
            "{saved}"
        );
    }

    #[test]
    fn a_long_claim_is_cut_and_the_document_is_not() {
        let name = "é".repeat(5000);
        let text = format!(r#"{{"openbindings":"0.2.0","name":"{name}","operations":{{}}}}"#);
        let claims = Claims::of(&document(&text));
        assert_eq!(claims.name, Some(format!("{}...", "é".repeat(200))));
    }

    #[test]
    fn only_what_the_runtime_fetched_counts_as_fetched() {
        let location = String::from("x");
        assert!(!Origin::File { location }.fetched());
        let url = r#"{"type":"url","location":"x"}"#;
        assert!(serde_json::from_str::<Origin>(url).unwrap().fetched());
        assert!(!Origin::Piped.fetched() && !Origin::Piped.asks_first());
        assert!(!Origin::Supplied.fetched() && Origin::Supplied.asks_first());
    }
}
