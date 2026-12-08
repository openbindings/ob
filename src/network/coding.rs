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
            if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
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
    if bytes.is_empty() {
        return Ok(bytes);
    }
    for _ in 0..layers {
        if bytes.len() > limit {
            break;
        }
        let cap = limit.saturating_add(1);
        let mut reader = flate2::read::MultiGzDecoder::new(&bytes[..]).take(cap as u64);
        let mut decoded = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            let needed = decoded.len() + n;
            if needed > decoded.capacity() {
                let capacity = needed.max(decoded.capacity().saturating_mul(2)).min(cap);
                decoded.reserve_exact(capacity - decoded.len());
            }
            decoded.extend_from_slice(&chunk[..n]);
        }
        bytes = decoded;
    }
    Ok(bytes)
}
