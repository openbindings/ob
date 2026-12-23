//! The toolkit group as every host of the trial exposes it: its name, and which
//! command calls which operation. The program, the natives, the OBI and the
//! grants are each host's own, and a caller states them.
use super::host::{self, Destination, Exposure, Host};

/// Register `document` as the toolkit group. Exposing a command grants nothing:
/// a call reaches only what the host lists in `grants`.
pub fn register(
    host: &mut Host,
    document: &[u8],
    grants: impl IntoIterator<Item = Destination>,
) -> Result<(), String> {
    let exposures = vec![
        Exposure::new("count-words", "countWords", Some("text")),
        Exposure::new("validate", "validateDocument", Some("document")),
    ];
    host.register("toolkit", host::admit(document)?, exposures, grants)
}
