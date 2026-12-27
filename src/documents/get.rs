//! ob get: the interface at an address becomes a file. It is read as every
//! command reads a URL, and saved as it was served. Where the file exists, ob says
//! what changes before it replaces it.
use super::*;
use crate::{
    install::interfaces::{Replaced, asked_about},
    installed_kinds,
    json::{self, Json, Members},
    kinds::{Destination, Reach, Template, located},
    network, output,
    programs::brought,
    run::Run,
    service,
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
        None => file_name(&network::document_url(address)?)?,
    };
    local(CommandId::Get, &file)?;
    let print = file == "-";
    if !print {
        // What --force does not replace either, such as a folder.
        storage::creatable(&file, true)?;
    }

    let input = obi::Reader::new(warnings).read(address)?;
    // JSON that declares no version is as little an OBI as a web page is.
    let doc = readable(&input, address)
        .and_then(|doc| match declares_version(doc) {
            true => Ok(doc),
            false => Err(unreadable_document(&input, address)),
        })
        .map_err(|error| described(error, &input, address))?;
    let root = doc.value().view();
    let name = root.get("name").and_then(|name| name.as_str());
    let operations = root.get("operations").and_then(|it| it.members());
    let operations = operations.map_or(0, Iterator::count);
    let sources = (input.validation.conformant())
        .map(|document| installed_kinds::reach(&installed_kinds::builtins(), &document));
    let json = arg(m, "format") == "json";
    let report = |saved: bool, changes: Members| {
        let conclusion = crate::native::conclusion(input.validation.report().conclusion);
        let mut members = vec![
            ("file", Json::string(&file)),
            ("address", Json::string(obi::reported(address))),
            ("saved", Json::Bool(saved)),
        ];
        members.extend(changes);
        members.push(("conclusion", Json::string(conclusion)));
        members.extend(name.as_deref().map(|name| ("name", Json::string(name))));
        members.push(("operations", Json::Number(operations)));
        members.extend((sources.as_ref()).map(|sources| ("sources", reported(sources))));
        let mut out = output::stdout();
        json::report(&mut out, members, warnings).and_then(|()| out.flush())
    };

    let mut changes = vec![];
    if print {
        output::result(&input.text, warnings)?;
    } else {
        let there = std::fs::symlink_metadata(&file).is_ok();
        let old = there.then(|| obi::file_bytes(&file, &Run::here()));
        let old = old.as_ref().map(|old| match old {
            Ok(old) => Ok(&**old),
            Err(problem) => Err(&*problem.message),
        });
        let shows = format!("ob show {}", operand(address));
        let replaced = || Replaced::of(&file, old, &input, &shows);
        let now = replaced();
        if there || now.asks {
            let all = now.changes.iter().map(Json::string).collect();
            changes.push(("changes", Json::Array(all)));
        }
        if let Err(refusal) = agreed(m, &file, there, &now, replaced) {
            if json {
                let accept = now.asks.then(|| ("accept", Json::string(&now.digest)));
                changes.extend(accept);
                // A reader that went away leaves the refusal.
                output::unless_gone(report(false, changes))?;
            }
            return Err(refusal.into());
        }
        if there && !json && !now.shown.is_empty() {
            say(&format!("{} changes", text::name(&file)), &now.shown)?;
        }
        now.save(&file, || match old {
            Some(Ok(old)) => storage::force(&file, old, &input.text),
            _ => storage::create(&file, &input.text, there),
        })?;
    }

    // A hint names the file, which stays as it is, where there is one.
    if let Some(broken) = show::diagnosis(&input, if print { address } else { &file }) {
        warnings.add(broken);
    }
    if let Some(about) = asked_about(address, input.origin.as_ref()) {
        let nothing = crate::document_limits::empty_document();
        let before = nothing.value().view();
        if let Some(programs) = brought(&file, &about, before, root, output::Tense::Done) {
            warnings.add(programs);
        }
    }
    if json {
        report(true, changes)
            .map_err(|e| output::after(e, output::written(&[text::name(&file)])))?;
    }
    let what = match print {
        true => format!("read {}", obi::label(address)),
        false => format!("saved {}", text::name(&file)),
    };
    let name =
        (name.as_deref()).map_or_else(String::new, |name| format!("{}, ", text::excerpt(name)));
    let mut lines = vec![format!("{what}: {name}{}", count(operations, "operation"))];
    if !json {
        let calls = calls(sources.as_ref());
        // The file is there now, so the same command alone would be refused.
        let rest = match print {
            true => "",
            false => "; the same command with --force -F json lists them all",
        };
        let calls = output::capped(&calls, |n| format!("and {n} more{rest}"));
        lines.extend(calls.iter().map(|line| format!("  {line}")));
    }
    output::summary(&mut output::stderr(), lines.join("\n"))?;
    Ok(Status::Done)
}

/// Whether the person agrees to what the file becomes. --force agrees that it is
/// replaced. A call that can use a sign-in in another way than it was given for
/// takes a yes of its own: at a terminal, or by --accept, for this change alone.
/// `again` compares once more, since something can have changed while a person read.
fn agreed(
    m: &ArgMatches,
    file: &str,
    there: bool,
    now: &Replaced,
    again: impl Fn() -> Replaced,
) -> std::result::Result<(), obi::Problem> {
    let (name, force) = (text::name(file), m.get_flag("force"));
    let accepted = m.get_one::<String>("accept");
    let is_agreed = match accepted {
        Some(accepted) => *accepted == now.digest || !there && !now.asks,
        None => !now.asks && (force || !there),
    };
    if is_agreed {
        return Ok(());
    }
    let mut details = now.shown.clone();
    let differs = match accepted {
        Some(_) => format!("--accept is for another change of {name} than this one"),
        None if there && !force => match now.changes.is_empty() {
            true => format!("{name} already exists, and is what the address has"),
            false => format!("{name} already exists and would change"),
        },
        None => format!("{name} would change what a stored sign-in is used for"),
    };
    if accepted.is_none() && (force || !there) && service::prompt::interactive() {
        say(&differs, &details)
            .map_err(|e| obi::Problem::new(Status::Trouble, "", obi::reason(&e)))?;
        // They are said once.
        details.clear();
        let question = match there {
            true => format!("Replace {name}? [y/N] "),
            false => format!("Save {name}? [y/N] "),
        };
        if service::ask(&question)? {
            if again().digest == now.digest {
                return Ok(());
            }
            let message = format!(
                "what would change for {name} is no longer what was shown, and nothing was written"
            );
            return Err(obi::Problem::new(Status::Refused, "", message)
                .hint("run the command again to see it as it is now".into()));
        }
    }
    let message = format!("{differs}; nothing was written");
    let mut refusal = obi::Problem::new(Status::Refused, "", message);
    refusal.details = details;
    let (address, argument) = (operand(arg(m, "address")), text::document_argument(file));
    let command = format!("ob get {address} {argument}");
    if now.asks {
        if there && !force {
            let hint = format!("at a terminal, {command} --force asks you and replaces it");
            refusal.hints.push(hint);
        }
        let hint = format!("{command} --accept {} makes this change", now.digest);
        refusal.hints.push(hint);
    } else if !now.changes.is_empty() {
        refusal.hints.push(format!("{command} --force replaces it"));
    }
    if now.compared && !now.changes.is_empty() {
        refusal.hints.push(format!(
            "ob merge {argument} {address} --ours --dry-run shows how to take in what is new and keep your own"
        ));
    }
    Err(refusal)
}
/// The address in a command that a person can copy, or a placeholder for one that can
/// hold a secret.
fn operand(address: &str) -> String {
    text::document_argument(obi::typed(address)).into_owned()
}
fn say(line: &str, details: &[String]) -> std::io::Result<()> {
    let mut lines = format!("{line}:");
    for detail in details {
        lines.push_str(&format!("\n  {detail}"));
    }
    output::summary(&mut output::stderr(), lines)
}

/// Where the calls of a document's sources go, a line for each place, and the
/// programs first. None is for a document that is not known to conform.
fn calls(sources: Option<&BTreeMap<String, Reach>>) -> Vec<String> {
    let Some(sources) = sources else {
        return vec!["ob cannot tell what it calls until it conforms".into()];
    };
    if sources.is_empty() {
        return vec!["calls nothing: it has no bindings".into()];
    }
    let (mut programs, mut others) = (vec![], vec![]);
    for (source, reach) in sources {
        let source = text::excerpt(source);
        let mut asks = false;
        for to in reach.to.iter().flatten() {
            match to {
                Destination::Program { name, file } => programs.push(format!(
                    "starts the program {}, {}, for the source {source}",
                    text::excerpt(name),
                    located(file.as_deref())
                )),
                Destination::Address(to) if to.url.is_none() => asks = true,
                Destination::Address(to) => {
                    others.push(format!("calls {}, for the source {source}", to.shown));
                }
                // No call goes there.
                Destination::SignIn(_) | Destination::UnreadSignIn(_) => {}
            }
        }
        if asks {
            others.push(format!(
                "ob will ask for a base URL, since the source {source} gives no whole server address"
            ));
        }
        match &reach.to {
            None => others.push(format!("ob cannot tell where the source {source} leads")),
            Some(_) if reach.partial => others.push(format!(
                "ob cannot tell where every binding of the source {source} leads"
            )),
            Some(to) if to.is_empty() => others.push(format!(
                "calls other operations of this document, for the source {source}"
            )),
            Some(_) => {}
        }
    }
    programs.append(&mut others);
    programs
}

fn reported(sources: &BTreeMap<String, Reach>) -> Json {
    let one = |(source, reach): (&String, &Reach)| {
        let (mut servers, mut programs) = (vec![], vec![]);
        let mut complete = reach.is_whole();
        for to in reach.to.iter().flatten() {
            match to {
                Destination::Address(to) => match &to.url {
                    Some(url) => servers.push(server(url, to.template.as_ref())),
                    None => complete = false,
                },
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
            ("complete", Json::Bool(complete)),
        ])
    };
    Json::Array(sources.iter().map(one).collect())
}
fn server(url: &str, template: Option<&Template>) -> Json {
    let mut members = vec![("url", Json::string(url))];
    if let Some(template) = template {
        members.push(("template", Json::string(&template.url)));
        members.extend((template.base.as_ref()).map(|base| ("base", Json::string(base))));
        let variables = template.variables.iter().map(|one| {
            let mut members = vec![("name", Json::string(&one.name))];
            members.extend((one.default.as_ref()).map(|it| ("default", Json::string(it))));
            let values = one.values.as_ref();
            members.extend(values.map(|all| {
                (
                    "values",
                    Json::Array(all.iter().map(Json::string).collect()),
                )
            }));
            Json::Object(members)
        });
        members.push(("variables", Json::Array(variables.collect())));
    }
    Json::Object(members)
}

/// The name of the file for what is at `url`: the last part of its path. Where
/// that says nothing of the interface or can be no file on some system, it is
/// the host's name. No path is made of either.
fn file_name(url: &reqwest::Url) -> Result<String> {
    let path = url.path();
    let last = path.rsplit('/').next().unwrap_or_default();
    let last = percent_encoding::percent_decode_str(last).decode_utf8();
    let last = last.map(|last| match last.to_ascii_lowercase().ends_with(".json") {
        true => last.into_owned(),
        false => format!("{last}.obi.json"),
    });
    last.ok()
        .filter(|name| !path.ends_with("/.well-known/openbindings") && fits_everywhere(name))
        .or_else(|| host_name(url))
        .ok_or_else(|| {
            Error::usage("the address gives no name that every system takes for a file")
                .hint("give the name of the file after the address")
        })
}

fn host_name(url: &reqwest::Url) -> Option<String> {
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
    let named = format!("host-{name}");
    [name, named].into_iter().find(|name| fits_everywhere(name))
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
        let name = |url: &str| file_name(&network::document_url(url).unwrap()).unwrap();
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
            ("https://a.test/openbindings", "openbindings.obi.json"),
            ("https://a.test/v1/TASKS.JSON", "TASKS.JSON"),
            ("https://a.test/tasks.v1", "tasks.v1.obi.json"),
            ("https://a.test/x.", "x..obi.json"),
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
        // Too long only with its ending.
        let long = "a".repeat(247);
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
        for last in ["console.json", "com10.json", "com.json", "a..b.json"] {
            assert_eq!(name(&format!("https://a.test/{last}")), last);
        }
        let part = "a".repeat(63);
        let host = format!("https://{part}.{part}.{part}.{}", "a".repeat(61));
        let refused = file_name(&network::document_url(&host).unwrap()).unwrap_err();
        assert!(matches!(refused, Error::Command(Status::Trouble, _)));
    }
}
