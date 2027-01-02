//! Independent caller for the historical wide-object exercise. These
//! bindings intentionally project a subset. Keep the earlier input mappings
//! even as the description that ob writes evolves.
const PARTIAL: [(&str, &str); 11] = [
    (
        "getDocument",
        r#"{"command": "get", "format": "json",
        "input": {"args": {"address": "address", "file": "file"}}}"#,
    ),
    (
        "copyOperations",
        // These three commands treat zero selector words as all entries.
        // Preserve a missing field, and refuse an explicit empty selection
        // before the repetition loses that distinction. Require the same
        // object as a map would, so an array cannot project its elements.
        concat!(
            r#"{"command": "merge", "format": "json", "input": ""#,
            "/* Omit operations for all, or give one or more names. */ ",
            "$type($) = 'object' and ($not($exists(operations)) or $count(operations) > 0) ",
            "? {'args': {'obi': file, 'from': from}, 'flags': {'operation': operations}} ",
            r#": $error('expected an object without an empty selection')"}"#,
        ),
    ),
    (
        "embedSchemas",
        concat!(
            r#"{"command": "bundle", "format": "json", "input": ""#,
            "/* Omit schemas for all, or give one or more URIs. */ ",
            "$type($) = 'object' and ($not($exists(schemas)) or $count(schemas) > 0) ",
            "? {'args': {'obi': file, 'uri': schemas}} ",
            r#": $error('expected an object without an empty selection')"}"#,
        ),
    ),
    (
        "pullSource",
        concat!(
            r#"{"command": "source pull", "format": "json", "input": ""#,
            "/* Omit key for all, or give one or more names. */ ",
            "$type($) = 'object' and ($not($exists(key)) or $count(key) > 0) ",
            "? {'args': {'obi': file, 'key': key}, 'flags': {'apply': apply}} ",
            r#": $error('expected an object without an empty selection')"}"#,
        ),
    ),
    (
        "callOperation",
        r#"{"command": "invoke",
        "input": "{'args': {'obi': file, 'operation': operation}, 'flags': {'input': $string(input), 'no-input': true}}"}"#,
    ),
    (
        "removeContext",
        r#"{"command": "context remove", "input": {"args": {"obi": "file", "source": "source"}}}"#,
    ),
    (
        "addSource",
        r#"{"command": "source add", "format": "json",
        "input": {"args": {"obi": "file", "key": "key"}, "flags": {"from": "from", "native-file": "native"}}}"#,
    ),
    (
        "addShortcut",
        r#"{"command": "shortcut add", "input": {"args": {"word": "word", "obi": "file"}}}"#,
    ),
    (
        "removeShortcut",
        r#"{"command": "shortcut remove", "input": {"args": {"word": "word"}}}"#,
    ),
    (
        "addProvider",
        r#"{"command": "provider add", "format": "json",
        "input": {"args": {"provider-obi": {"const": "-"}}, "flags": {"job": "jobs"}, "stdin": "document"}}"#,
    ),
    (
        "removeProvider",
        r#"{"command": "provider remove", "input": {"args": {"id": "id"}}}"#,
    ),
];

pub fn binding(name: &str) -> Option<&'static str> {
    PARTIAL
        .into_iter()
        .find(|(key, _)| *key == name)
        .map(|(_, data)| data)
}
