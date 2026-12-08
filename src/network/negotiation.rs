//! HTTP negotiation fields reported by description reads and calls.
pub(crate) const ACCEPT: &str = "gzip, identity";

/// The native HTTP client supplies this field when the request has no Accept.
pub(crate) const DEFAULT_ACCEPT: &str = "*/*";

pub(crate) fn sent_accept(accept: Option<&str>, encoding: Option<&str>) -> String {
    format!(
        "request sent Accept: {}, Accept-Encoding: {}",
        accept.unwrap_or("absent"),
        encoding.unwrap_or("absent"),
    )
}

pub(crate) fn unremoved(encoding: &str) -> String {
    format!("response Content-Encoding: {encoding}. ob removes gzip and x-gzip")
}

/// Count gzip layers. Identity needs no work. An unknown coding leaves the
/// entire body on the wire, including when another layer is gzip.
pub(crate) fn gzip_layers<'a>(fields: impl Iterator<Item = &'a [u8]>) -> Option<usize> {
    let mut layers = 0;
    for field in fields {
        for coding in std::str::from_utf8(field).ok()?.split(',').map(str::trim) {
            if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
                layers += 1;
            } else if !(coding.is_empty() || coding.eq_ignore_ascii_case("identity")) {
                return None;
            }
        }
    }
    Some(layers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_fields_are_named_when_one_is_absent() {
        assert_eq!(
            sent_accept(None, Some(ACCEPT)),
            "request sent Accept: absent, Accept-Encoding: gzip, identity"
        );
        assert_eq!(
            sent_accept(Some(DEFAULT_ACCEPT), None),
            "request sent Accept: */*, Accept-Encoding: absent"
        );
    }
}
