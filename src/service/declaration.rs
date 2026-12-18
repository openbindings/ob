//! The SDK's version decision applies to the single top-level declaration.
//! When full document admission hits a structural limit, a fetch still needs
//! to distinguish a versioned JSON text from a prefix followed by invalid JSON.
use openbindings::{Conformance, DocumentValidation};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

pub(super) fn from_document(validation: &DocumentValidation, bytes: &[u8]) -> Option<String> {
    if let Some(doc) = validation.document() {
        let mut members = doc
            .value()
            .view()
            .members()?
            .filter(|m| m.name.as_str().as_deref() == Some("openbindings"));
        let version = members.next()?.value.as_str()?;
        return members.next().is_none().then(|| version.into_owned());
    }
    if validation.report().conclusion != Conformance::Undetermined
        || bytes.len() > crate::document_limits::BYTES
    {
        return None;
    }
    let mut text = serde_json::Deserializer::from_str(std::str::from_utf8(bytes).ok()?);
    let version = (&mut text).deserialize_map(VersionMember).ok()?;
    text.end().ok()?;
    version
}

struct VersionMember;
impl<'de> Visitor<'de> for VersionMember {
    type Value = Option<String>;
    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut declared = None;
        while let Some(name) = map.next_key::<&RawValue>()? {
            // Raw member names preserve the JSON grammar even when another
            // member name contains an unpaired UTF-16 escape. The SDK decodes
            // the name and the one string we retain. Other values are skipped
            // with serde_json's iterative, grammar-checking IgnoredAny visitor.
            let key =
                crate::document_limits::value(name.get()).map_err(serde::de::Error::custom)?;
            if key.view().as_str().as_deref() != Some("openbindings") {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            if declared.is_some() {
                return Err(serde::de::Error::duplicate_field("openbindings"));
            }
            let value = map.next_value::<&RawValue>()?;
            declared = value
                .get()
                .starts_with('"')
                .then(|| crate::document_limits::value(value.get()).ok())
                .flatten()
                .and_then(|v| v.view().as_str().map(std::borrow::Cow::into_owned));
            if declared.is_none() {
                return Err(serde::de::Error::custom("invalid version string"));
            }
        }
        Ok(declared)
    }
}
