use crate::text;
use std::borrow::Cow;

/// A resource label omits the fragment, which names a part of the same resource.
pub(crate) fn label(uri: &str) -> String {
    let resource = uri.split('#').next().unwrap_or(uri);
    text::visible(&public_uri(resource)).into_owned()
}

/// Keep ordinary query selectors and hide values in credential fields. Match
/// percent-encoded parameter names too, while displaying their original spelling.
pub(crate) fn public_uri(uri: &str) -> Cow<'_, str> {
    let end = uri.find('#').unwrap_or(uri.len());
    let (resource, fragment) = uri.split_at(end);
    let (base, query) = resource.split_once('?').unwrap_or((resource, ""));
    let public_base = text::uncredentialed(base);
    if query.is_empty() && public_base == base {
        return Cow::Borrowed(uri);
    }
    let mut shown = public_base.into_owned();
    if resource.contains('?') {
        shown.push('?');
        for (index, pair) in query.split('&').enumerate() {
            if index != 0 {
                shown.push('&');
            }
            if let Some((name, value)) = pair.split_once('=')
                && !value.is_empty()
                && credential_parameter(name)
            {
                shown.push_str(name);
                shown.push_str("=<masked>");
            } else {
                shown.push_str(pair);
            }
        }
    }
    shown.push_str(fragment);
    if shown == uri {
        Cow::Borrowed(uri)
    } else {
        Cow::Owned(shown)
    }
}

fn credential_parameter(name: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(name).decode_utf8_lossy();
    let name = decoded.to_ascii_lowercase();
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| {
            matches!(
                part,
                "auth"
                    | "authorization"
                    | "credential"
                    | "jwt"
                    | "key"
                    | "password"
                    | "secret"
                    | "session"
                    | "sig"
                    | "signature"
                    | "token"
            )
        })
        || matches!(
            name.as_str(),
            "apikey" | "accesskey" | "accesstoken" | "clientsecret" | "idtoken" | "refreshtoken"
        )
}

/// Apply the same URI spelling to quoted references and the remedy appended by
/// the adapter. Other quoted values, such as pointers, do not carry a query.
pub(crate) fn message(message: &str) -> Cow<'_, str> {
    if !message.contains('?') && !message.contains('@') {
        return Cow::Borrowed(message);
    }
    let mut shown = String::new();
    let mut rest = message;
    while let Some((head, quoted)) = rest.split_once('"') {
        shown.push_str(head);
        let token = &rest[head.len()..];
        let mut stream = serde_json::Deserializer::from_str(token).into_iter::<String>();
        if let Some(Ok(value)) = stream.next() {
            let end = stream.byte_offset();
            match public_uri(&value) {
                Cow::Borrowed(_) => shown.push_str(&token[..end]),
                Cow::Owned(masked) => {
                    shown.push_str(&serde_json::to_string(&masked).expect("JSON string"))
                }
            }
            rest = &token[end..];
        } else {
            shown.push('"');
            rest = quoted;
        }
    }
    shown.push_str(rest);
    if let Some((head, uri)) = shown.rsplit_once(" Supply the resource at ")
        && let Some(uri) = uri.strip_suffix('.')
        && let Cow::Owned(masked) = public_uri(uri)
    {
        shown = format!("{head} Supply the resource at {masked}.");
    }
    if shown == message {
        Cow::Borrowed(message)
    } else {
        Cow::Owned(shown)
    }
}
