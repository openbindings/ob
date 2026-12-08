/// A public label for a member name containing URL userinfo.
pub fn member_without_userinfo(name: &str) -> Option<String> {
    if !name.contains('@') {
        return None;
    }
    let name = name.trim();
    let relative = name.starts_with("//");
    let url = if relative {
        url::Url::parse(&format!("https:{name}"))
    } else {
        url::Url::parse(name)
    };
    if let Ok(url) = url
        && (!url.username().is_empty() || url.password().is_some())
    {
        let origin = url.origin();
        return Some(if relative {
            format!(
                "//{}",
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        } else if origin.is_tuple() {
            origin.ascii_serialization()
        } else {
            format!(
                "{}://{}",
                url.scheme(),
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        });
    }
    // A name can contain a URL with userinfo even when it is not itself a URL.
    let authority_has_userinfo = |rest: &str| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    };
    (name.strip_prefix("//").is_some_and(authority_has_userinfo)
        || name
            .match_indices("://")
            .any(|(at, separator)| authority_has_userinfo(&name[at + separator.len()..])))
    .then(|| "<URL>".into())
}
