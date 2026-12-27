//! ob get: the interface at an address becomes a file. It is read as every
//! command reads a URL, and saved as it was served.
use super::*;
use crate::{
    install::interfaces::asked_about,
    installed_kinds,
    json::{self, Json},
    kinds::{Destination, Reach, located},
    network, output,
    programs::brought,
};
use std::collections::BTreeMap;

pub(super) fn run(m: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let address = arg(m, "address");
    if !obi::is_url(address) {
        return Err(syntax(
            CommandId::Get,
            "the address must be an http or https URL, such as https://api.example.com",
        ));
    }
    let file = match m.get_one::<String>("file") {
        Some(file) => file.clone(),
        None => file_name(&network::document_url(address)?),
    };
    local(CommandId::Get, &file)?;
    let (print, force) = (file == "-", m.get_flag("force"));
    if !print {
        storage::creatable(&file, force)?;
    }

    let input = obi::Reader::new(warnings).read(address)?;
    // JSON that declares no version is as little an OBI as a web page is.
    let doc = readable(&input, address)
        .and_then(|doc| match declares_version(doc) {
            true => Ok(doc),
            false => Err(unreadable_document(&input, address)),
        })
        .map_err(|error| described(error, &input, address))?;
    if print {
        output::result(&input.text, warnings)?;
    } else {
        storage::create(&file, &input.text, force)?;
    }

    // A hint names the file, which stays as it is, where there is one.
    if let Some(broken) = show::diagnosis(&input, if print { address } else { &file }) {
        warnings.add(broken);
    }
    let root = doc.value().view();
    if let Some(about) = asked_about(address, input.origin.as_ref()) {
        let nothing = crate::document_limits::empty_document();
        let before = nothing.value().view();
        if let Some(programs) = brought(&file, &about, before, root, output::Tense::Done) {
            warnings.add(programs);
        }
    }
    let name = root.get("name").and_then(|name| name.as_str());
    let operations = root.get("operations").and_then(|it| it.members());
    let operations = operations.map_or(0, Iterator::count);
    let sources = (input.validation.conformant())
        .map(|document| installed_kinds::reach(&installed_kinds::builtins(), &document));

    let json = arg(m, "format") == "json";
    if json {
        let conclusion = crate::native::conclusion(input.validation.report().conclusion);
        let mut members = vec![
            ("file", Json::string(&file)),
            ("address", Json::string(obi::reported(address))),
            ("conclusion", Json::string(conclusion)),
        ];
        members.extend(name.as_deref().map(|name| ("name", Json::string(name))));
        members.push(("operations", Json::Number(operations)));
        members.extend((sources.as_ref()).map(|sources| ("sources", reported(sources))));
        let mut out = output::stdout();
        json::report(&mut out, members, warnings)
            .and_then(|()| out.flush())
            .map_err(|e| output::after(e, output::written(&[text::name(&file)])))?;
    }
    let what = match print {
        true => format!("read {}", obi::label(address)),
        false => format!("saved {}", text::name(&file)),
    };
    let name = name.map_or_else(String::new, |name| format!("{}, ", text::excerpt(&name)));
    let mut lines = vec![format!("{what}: {name}{}", count(operations, "operation"))];
    if !json {
        let calls = calls(sources.as_ref());
        let rest = if print {
            ""
        } else {
            "; -F json lists them all"
        };
        let calls = output::capped(&calls, |n| format!("and {n} more{rest}"));
        lines.extend(calls.iter().map(|line| format!("  {line}")));
    }
    output::summary(&mut output::stderr(), lines.join("\n"))?;
    Ok(Status::Done)
}

/// Where the calls of a document's sources go, a line for each place. None is
/// for a document that is not known to conform.
fn calls(sources: Option<&BTreeMap<String, Reach>>) -> Vec<String> {
    let Some(sources) = sources else {
        return vec!["ob cannot tell what it calls until it conforms".into()];
    };
    if sources.is_empty() {
        return vec!["calls nothing: it has no bindings".into()];
    }
    let mut lines = vec![];
    for (source, reach) in sources {
        let source = text::excerpt(source);
        lines.extend(reach.to.iter().flatten().filter_map(|to| match to {
            Destination::Address(to) => {
                Some(format!("calls {}, for the source {source}", to.shown))
            }
            Destination::Program { name, file } => Some(format!(
                "starts the program {}, {}, for the source {source}",
                text::excerpt(name),
                located(file.as_deref())
            )),
            // No call goes there.
            Destination::SignIn(_) | Destination::UnreadSignIn(_) => None,
        }));
        if !reach.is_whole() {
            let place = if reach.to.is_some() {
                "everywhere"
            } else {
                "where"
            };
            lines.push(format!("ob cannot tell {place} the source {source} leads"));
        }
    }
    lines
}

fn reported(sources: &BTreeMap<String, Reach>) -> Json {
    let one = |(source, reach): (&String, &Reach)| {
        let (mut servers, mut programs) = (vec![], vec![]);
        for to in reach.to.iter().flatten() {
            match to {
                Destination::Address(to) => servers.push(Json::string(&to.url)),
                Destination::Program { name, file } => {
                    let file = file.as_ref().map(|file| file.to_string_lossy());
                    let file = file.map(|file| ("file", Json::string(file)));
                    let name = ("name", Json::string(name));
                    programs.push(Json::Line(std::iter::once(name).chain(file).collect()));
                }
                Destination::SignIn(_) | Destination::UnreadSignIn(_) => {}
            }
        }
        Json::Object(vec![
            ("source", Json::string(source)),
            ("servers", Json::Array(servers)),
            ("programs", Json::Array(programs)),
            ("complete", Json::Bool(reach.is_whole())),
        ])
    };
    Json::Array(sources.iter().map(one).collect())
}

/// The name of the file for what is at `url`: the last part of its path. Where
/// that says nothing of the interface or can be no file on some system, it is
/// the host's name. No path is made of either.
fn file_name(url: &reqwest::Url) -> String {
    let path = url.path();
    let last = path.rsplit('/').next().unwrap_or_default();
    percent_encoding::percent_decode_str(last)
        .decode_utf8()
        .ok()
        .filter(|name| !path.ends_with("/.well-known/openbindings") && fits_everywhere(name))
        .map_or_else(|| host_name(url), |name| name.into_owned())
}

fn host_name(url: &reqwest::Url) -> String {
    let mut name = url.host_str().unwrap_or_default().replace(['[', ']'], "");
    if name.starts_with(':') {
        // The same IPv6 address, and no name that starts like an option.
        name.insert(0, '0');
    }
    if let Some(port) = url.port() {
        name.push_str(&format!("-{port}"));
    }
    name.push_str(".obi.json");
    let kept = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let name = name.replace(|c| !kept(c), "-");
    match fits_everywhere(&name) {
        true => name,
        false => format!("host-{name}"),
    }
}

/// Whether macOS, Linux and Windows all take this as the name of a file in a
/// folder, that every one shows as it is and no command reads as an option.
fn fits_everywhere(name: &str) -> bool {
    // Windows opens a device by these, also with an ending.
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_lowercase();
    let numbered = |device| {
        let mut number = stem.strip_prefix(device).unwrap_or_default().chars();
        matches!(number.next(), Some('0'..='9' | '¹' | '²' | '³')) && number.next().is_none()
    };
    let device = matches!(&*stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || numbered("com")
        || numbered("lpt");
    !device
        && (1..=255).contains(&name.len())
        && !name.starts_with(['.', '-', ' '])
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && text::visible(name) == name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_named_after_the_address() {
        let name = |url: &str| file_name(&network::document_url(url).unwrap());
        for (url, expected) in [
            ("https://API.example.com", "api.example.com.obi.json"),
            ("https://api.example.com:443/", "api.example.com.obi.json"),
            ("http://localhost:8080", "localhost-8080.obi.json"),
            ("http://[::1]:8080", "0--1-8080.obi.json"),
            ("http://[2001:db8::1]", "2001-db8--1.obi.json"),
            ("https://aux.example.com", "host-aux.example.com.obi.json"),
            ("https://a.test/.well-known/openbindings", "a.test.obi.json"),
            (
                "https://a.test/x/.well-known/openbindings",
                "a.test.obi.json",
            ),
            ("https://a.test/openbindings", "openbindings"),
            (
                "https://a.test/v1/tasks.obi.json?token=s#x",
                "tasks.obi.json",
            ),
            ("https://a.test/gr%C3%B6%C3%9Fe.json", "größe.json"),
            ("https://a.test/a%20b.json", "a b.json"),
            ("https://a.test/v1/", "a.test.obi.json"),
            ("https://a.test/?q=1", "a.test.obi.json"),
        ] {
            assert_eq!(name(url), expected, "{url}");
        }
        let long = "a".repeat(256);
        for last in [
            "..%2Fx",
            "x%2Fy",
            "x%5Cy",
            "%2e%2e",
            "%2E",
            ".profile",
            "-",
            "-rf",
            "C%3Ax",
            "x.",
            "x%20",
            "%20x",
            "x%00",
            "x%0Ay",
            "x%1B%5B31m",
            "%FF",
            "x%E2%80%AEy",
            "NUL",
            "nul.json",
            "Con.tar.gz",
            "com1",
            "LPT9.json",
            "com%C2%B9.json",
            "conin$",
            "a%3Fb",
            "a*b",
            "a%7Cb",
            "a%22b",
            "a%3Cb",
            &long,
        ] {
            let url = format!("https://a.test/v1/{last}");
            assert_eq!(name(&url), "a.test.obi.json", "{last}");
        }
        for last in ["console.json", "com10", "com", "nullable.json", "a..b"] {
            assert_eq!(name(&format!("https://a.test/{last}")), last);
        }
    }
}
