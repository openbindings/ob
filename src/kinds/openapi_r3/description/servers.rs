//! The servers that a call of an operation can go to. Whatever asks that, a call
//! or the review of a new version, reads them here, so that no two of them differ.
use super::OpenApi;
use dynamic_openapi_client::{
    Operation, exact::Value, graph::ReferenceKind, inspect::ServerDescription,
};
use openbindings::JsonRef;

/// The address that a relative server is read from: where the description is.
pub(super) fn base(source: JsonRef<'_>) -> Option<reqwest::Url> {
    let location = source.get("location")?.as_str()?;
    reqwest::Url::parse(&location).ok()
}

/// The servers of this operation, as the adapter reads them for a call: its own,
/// else its Path Item's, else the document's, else the one at `/`. An empty list
/// is none of these. None where they cannot be read.
pub(super) fn of(description: &OpenApi, operation: &Operation) -> Option<Vec<ServerDescription>> {
    // The client stops at the first list that is written, also at an empty one.
    let first = operation.inspect().servers;
    if super::swagger(description) || !first.as_ref().is_some_and(is_empty) {
        return operation.servers().ok();
    }
    let lists = [
        operation.value().get("servers"),
        of_path_item(description, operation.path()),
        description.root().get("servers"),
    ];
    first_of(lists)
}
/// The servers that an operation without its own would have. Not for Swagger 2.0,
/// where only an operation tells.
pub(super) fn of_document(description: &OpenApi) -> Option<Vec<ServerDescription>> {
    let is_read = !super::swagger(description);
    is_read.then(|| first_of([description.root().get("servers")]))?
}
fn is_empty(list: &Value) -> bool {
    list.elements().is_some_and(|all| all.len() == 0)
}
/// The servers of the first of these lists that has one, else the one at `/`.
fn first_of<const N: usize>(lists: [Option<Value>; N]) -> Option<Vec<ServerDescription>> {
    let Some(list) = lists.into_iter().flatten().find(|list| !is_empty(list)) else {
        return Some(vec![ServerDescription {
            url: "/".into(),
            variables: None,
            authored: vec![],
        }]);
    };
    let read = |server: Value| {
        Some(ServerDescription {
            url: server.get("url")?.as_str()?.to_owned(),
            variables: server.get("variables"),
            authored: vec![server],
        })
    };
    list.elements()?.map(read).collect()
}
/// The first server list that a Path Item, or one that it refers to, writes.
fn of_path_item(description: &OpenApi, path: &str) -> Option<Value> {
    let pointer = format!("/paths/{}", path.replace('~', "~0").replace('/', "~1"));
    let site = description.protocol_at(&pointer, ReferenceKind::PathItem);
    let found = description.resolve_protocol(&site.ok()?).ok()?;
    found.chain.iter().find_map(|item| item.get("servers"))
}
