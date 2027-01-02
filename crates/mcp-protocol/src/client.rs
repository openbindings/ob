//! Client operations over a settled session.
use crate::{
    JsonKind, JsonObject, JsonValue, Revision,
    agree::Agreement,
    link::{Answer, Failure, Session, Stage, Work},
    wire,
};
use std::collections::BTreeSet;
/// A listing returned an invalid or repeated cursor.
#[derive(Debug)]
pub struct BadCursor;
/// Pages read before this implementation stops and says that its list is partial.
pub const MAX_PAGES: usize = 1000;

/// The place in a listing.
#[derive(Default)]
pub struct Cursor {
    next: Option<JsonValue>,
    seen: BTreeSet<String>,
}
impl Cursor {
    pub fn current(&self) -> Option<&JsonValue> {
        self.next.as_ref()
    }
    /// Move past this page. `Ok(false)` after the last one, and `Err` for a cursor that is no
    /// string or came before.
    pub fn advance(&mut self, page: &JsonValue) -> Result<bool, BadCursor> {
        let next = page.get("nextCursor").filter(|next| next.kind() != JsonKind::Null);
        let Some(next) = next else {
            return Ok(false);
        };
        if next.kind() != JsonKind::String || !self.seen.insert(next.text().into_owned()) {
            return Err(BadCursor);
        }
        self.next = Some(next.to_owned());
        Ok(true)
    }
}

#[derive(Debug)]
pub struct ToolPages {
    pub pages: Vec<JsonValue>,
    /// False if an implementation limit cut the list short.
    pub finished: bool,
}

#[derive(Debug)]
pub enum ListFailure {
    Protocol { code: Option<i64>, error: JsonObject, status: Option<u16> },
    Failed(Failure),
    Timeout,
    Listing,
}

/// Read the server's tools. A server without this capability is never asked.
/// Stop after a complete page crosses the caller's byte budget, or after MAX_PAGES.
/// Acquiring credentials, any permitted repetition and each deadline belong to the host.
pub async fn list_tools<'l>(
    session: &mut Session<'_>,
    agreed: &Agreement,
    most: usize,
    timeout: impl Fn() -> Work<'l, ()>,
) -> Result<ToolPages, ListFailure> {
    let revision = agreed.revision;
    let finish = |pages, finished| ToolPages { pages, finished };
    if !agreed.declares("/tools") {
        return Ok(finish(Vec::new(), true));
    }
    let mut pages = Vec::new();
    let mut bytes: usize = 0;
    let mut cursor = Cursor::default();
    // How often the current page was refused for want of authorization.
    let mut attempt = 0;
    while pages.len() < MAX_PAGES {
        let fields = match revision {
            Revision::Modern2026 => wire::modern_fields("tools/list", None),
            Revision::Legacy2025 => Vec::new(),
        };
        let params = wire::list_params(
            revision,
            &session.offers(revision),
            session.introduction(),
            cursor.current(),
        );
        let limit = timeout();
        let answer = session.ask_within(revision, "tools/list", &params, fields, limit).await;
        attempt += 1;
        if let Some(Answer::Failed(failure)) = &answer
            && session.may_repeat(failure, Stage::Before, attempt).await
        {
            continue;
        }
        attempt = 0;
        let page = match answer {
            Some(Answer::Result(page)) => page,
            Some(Answer::Error { code, error, status }) => {
                return Err(ListFailure::Protocol { code, error, status });
            }
            Some(Answer::Failed(f)) => return Err(ListFailure::Failed(f)),
            None => return Err(ListFailure::Timeout),
        };
        let kind = page.get("resultType").map(|kind| kind.to_owned());
        if revision == Revision::Modern2026
            && kind.is_some_and(|kind| kind.view().as_str().as_deref() != Some("complete"))
        {
            return Err(ListFailure::Listing);
        }
        let more = cursor.advance(&page).map_err(|_| ListFailure::Listing)?;
        bytes = bytes.saturating_add(page.text().len());
        pages.push(page);
        if !more {
            return Ok(finish(pages, true));
        }
        if bytes > most {
            break;
        }
    }
    Ok(finish(pages, false))
}
