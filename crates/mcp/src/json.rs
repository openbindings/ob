//! Exact JSON composition. Values are joined as text, so that a number or string token received
//! from one side reaches the other unchanged.
use openbindings::JsonValue;

/// One JSON string token.
pub(crate) fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("a Rust string serializes")
}

/// An object from member names and complete JSON texts, in order.
pub(crate) fn object<'a>(members: impl IntoIterator<Item = (&'a str, String)>) -> String {
    let body: Vec<String> =
        members.into_iter().map(|(name, value)| format!("{}:{value}", quote(name))).collect();
    format!("{{{}}}", body.join(","))
}

/// [`object`] for names that are already owned.
pub(crate) fn entries(members: &[(String, String)]) -> String {
    object(members.iter().map(|(name, value)| (&**name, value.clone())))
}

/// An array from complete JSON texts.
pub(crate) fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// The same JSON without whitespace between tokens. Tokens are copied unchanged.
pub(crate) fn compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    for character in text.chars() {
        if in_string {
            out.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else if !matches!(character, ' ' | '\t' | '\r' | '\n') {
            in_string = character == '"';
            out.push(character);
        }
    }
    out
}

/// Read composed text back. `None` means the SDK's admission limits were reached.
pub(crate) fn value(text: String) -> Option<JsonValue> {
    JsonValue::parse(text).ok()
}
