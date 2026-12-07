//! The HTTP content codings ob can remove. Both the wire body and each
//! decoded representation are bounded by the caller's body limit.
use std::io::{self, Read};

pub(crate) const UNSUPPORTED: &str = "the response has a content encoding ob does not decode";
pub(crate) const INVALID_GZIP: &str = "invalid gzip response body";
pub(crate) const ACCEPT: &str = "gzip, identity";

/// Count gzip layers. Identity needs no work. An unknown coding leaves the
/// entire body on the wire, including when another layer is gzip.
pub(crate) fn gzip_layers<'a>(fields: impl Iterator<Item = &'a [u8]>) -> Option<usize> {
    let mut layers = 0;
    for field in fields {
        for coding in std::str::from_utf8(field).ok()?.split(',').map(str::trim) {
            if coding.eq_ignore_ascii_case("gzip") {
                layers += 1;
            } else if !(coding.is_empty() || coding.eq_ignore_ascii_case("identity")) {
                return None;
            }
        }
    }
    Some(layers)
}

/// Keep at most one byte past the limit, so reaching it exactly still
/// checks the gzip trailer and distinguishes a complete representation.
pub(crate) fn decode(mut bytes: Vec<u8>, layers: usize, limit: usize) -> io::Result<Vec<u8>> {
    for _ in 0..layers {
        if bytes.len() > limit {
            break;
        }
        let mut decoded = Vec::new();
        flate2::read::MultiGzDecoder::new(&bytes[..])
            .take(limit.saturating_add(1) as u64)
            .read_to_end(&mut decoded)?;
        bytes = decoded;
    }
    Ok(bytes)
}
