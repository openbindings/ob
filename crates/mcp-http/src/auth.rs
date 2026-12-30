//! Reading `WWW-Authenticate`. The result is a fact for the host. Nothing here fetches, authorizes or repeats.
//!
//! The grammar is that of RFC 9110, section 11, and a missing comma is forgiven. Reading ends where nothing more can be read, so the
//! last challenge can be incomplete. The field values as sent are always kept beside it, because they show what was not read.
use crate::fields::is_token;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Challenge {
    /// As sent, for example `Bearer`.
    pub scheme: String,
    /// Names in lower case.
    pub parameters: Vec<(String, String)>,
    /// The single token that some schemes use in place of parameters.
    pub token: Option<String>,
}

impl Challenge {
    pub fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters.iter().find(|(parameter, _)| parameter == name).map(|(_, value)| value.as_str())
    }
    pub fn is_bearer(&self) -> bool {
        self.scheme.eq_ignore_ascii_case("bearer")
    }
}

/// The challenges of one field value, up to the first part that cannot be read.
pub fn challenges(value: &str) -> Vec<Challenge> {
    let mut rest = Rest(value);
    let mut found: Vec<Challenge> = Vec::new();
    loop {
        rest.skip(&[' ', '\t', ',']);
        let word = rest.token();
        if word.is_empty() {
            return found;
        }
        if let Some(current) = found.last_mut()
            && rest.equals()
        {
            let Some(value) = rest.value() else { return found };
            current.parameters.push((word.to_ascii_lowercase(), value));
            continue;
        }
        let mut challenge = Challenge { scheme: word.to_owned(), ..Challenge::default() };
        rest.skip(&[' ', '\t']);
        challenge.token = rest.whole_token();
        found.push(challenge);
    }
}

struct Rest<'a>(&'a str);

impl<'a> Rest<'a> {
    fn skip(&mut self, characters: &[char]) {
        self.0 = self.0.trim_start_matches(characters);
    }

    fn token(&mut self) -> &'a str {
        let end = self.0.find(|c: char| !c.is_ascii() || !is_token(c.encode_utf8(&mut [0; 4]))).unwrap_or(self.0.len());
        let (token, rest) = self.0.split_at(end);
        self.0 = rest;
        token
    }

    /// Take a `=`, with blanks around it.
    fn equals(&mut self) -> bool {
        match self.0.trim_start_matches([' ', '\t']).strip_prefix('=') {
            Some(rest) => {
                self.0 = rest.trim_start_matches([' ', '\t']);
                true
            }
            None => false,
        }
    }

    fn value(&mut self) -> Option<String> {
        let Some(quoted) = self.0.strip_prefix('"') else {
            let token = self.token();
            return (!token.is_empty()).then(|| token.to_owned());
        };
        let mut text = String::new();
        let mut escaped = false;
        for (index, character) in quoted.char_indices() {
            match character {
                _ if escaped => {
                    text.push(character);
                    escaped = false;
                }
                '\\' => escaped = true,
                '"' => {
                    self.0 = &quoted[index + 1..];
                    return Some(text);
                }
                _ => text.push(character),
            }
        }
        None
    }

    /// A token up to the next comma, such as `YWJj==`, and not the start of `name=value` or of another scheme.
    fn whole_token(&mut self) -> Option<String> {
        let end = self.0.find([',', ' ', '\t']).unwrap_or(self.0.len());
        let (word, rest) = self.0.split_at(end);
        let after = rest.trim_start_matches([' ', '\t']);
        let bare = word.trim_end_matches('=');
        let characters = |c: char| c.is_ascii_alphanumeric() || "-._~+/".contains(c);
        let whole = !bare.is_empty() && bare.chars().all(characters) && (after.is_empty() || after.starts_with(','));
        if whole {
            self.0 = rest;
        }
        whole.then(|| word.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_of_the_page() {
        let value = r#"Bearer resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource", scope="files:read""#;
        let found = challenges(value);
        assert_eq!(found.len(), 1);
        assert!(found[0].is_bearer());
        assert_eq!(found[0].parameter("scope"), Some("files:read"));
        assert_eq!(
            found[0].parameter("resource_metadata"),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource")
        );
    }

    #[test]
    fn several_challenges_and_odd_ones() {
        let found =
            challenges(r#"Basic realm="a \"b\", c", Bearer error=insufficient_scope , Negotiate YWJj==, Digest"#);
        let schemes: Vec<&str> = found.iter().map(|challenge| challenge.scheme.as_str()).collect();
        assert_eq!(schemes, ["Basic", "Bearer", "Negotiate", "Digest"]);
        assert_eq!(found[0].parameter("realm"), Some("a \"b\", c"));
        assert_eq!(found[1].parameter("error"), Some("insufficient_scope"));
        assert_eq!(found[2].token.as_deref(), Some("YWJj=="));
        assert_eq!(challenges(r#"Bearer scope="open"#).len(), 1);
        assert!(challenges("").is_empty());
    }
}
