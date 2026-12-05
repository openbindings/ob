//! Read a description once and ask the built-in readers which kind takes it.
use super::*;
use crate::kinds::{DescriptionHints, DescriptionInput, Ingested, Retrieval};
use crate::network;
use std::io::Read;

struct Hints<'a>(&'a ArgMatches);
impl DescriptionHints for Hints<'_> {
    fn piped(&self, location: &str) -> String {
        add::piped(self.0, location)
    }
    fn add(&self, options: &str) -> String {
        format!(
            "ob source add {} {}{options}",
            hint_document(one(self.0, "obi")),
            text::shell(one(self.0, "key"))
        )
    }
}
/// Bytes `--from` gave: as many as the kinds read and one more; the size
/// the file or the response said they have, if it said; and for a URL, the
/// URI that served them.
struct Bytes {
    bytes: Vec<u8>,
    size: Option<u64>,
    location: Option<String>,
}

pub(super) fn ingest(
    m: &ArgMatches,
    warnings: &Warnings,
    builtins: &Registry,
) -> Result<Option<Ingested>> {
    let Some(from) = arg(m, "from") else {
        return Ok(None);
    };
    let named = arg(m, "kind");
    let readers = builtins.description_readers(named);
    let shown = shown(from);
    let unrecognised = || {
        Error::refuse(format!(
            "no built-in kind recognises {shown} as a source description; nothing was written"
        ))
    };
    if readers.is_empty() {
        let Some(kind) = named else {
            return Err(unrecognised());
        };
        let mut error = Error::usage(format!(
            "no built-in reader takes descriptions for {}; give the data of {} with --data",
            text::visible(kind),
            text::visible(kind)
        ));
        let kinds = builtins
            .iter()
            .filter(|p| p.description_reader().is_some())
            .map(Provider::kind);
        for close in crate::names::close_kinds(kind, kinds) {
            error
                .hints
                .push(format!("did you mean {}?", text::visible(close)));
        }
        return Err(error);
    }

    let hints = Hints(m);
    let local = if obi::is_url(from) {
        None
    } else {
        let limit = readers
            .iter()
            .map(|r| r.retrieval().limit)
            .max()
            .unwrap_or_default();
        Some(local(from, limit)?)
    };
    let mut fetched = Vec::new();
    let mut first_error = None;
    let mut redirect = None;
    for reader in readers {
        let policy = reader.retrieval();
        let (bytes, moved) = if let Some(bytes) = &local {
            (bytes, None)
        } else {
            let index = fetched.iter().position(|(p, _)| *p == policy);
            let read = match index {
                Some(i) => &fetched[i],
                None => {
                    let read = fetch(from, policy, || reader.sign_in(from, &hints))?;
                    fetched.push((policy, read));
                    fetched.last().expect("just added")
                }
            };
            (&read.1.0, read.1.1.as_deref())
        };
        redirect = moved.map(str::to_owned);
        let input = DescriptionInput {
            from,
            shown: &shown,
            bytes: &bytes.bytes,
            size: bytes.size,
            location: bytes.location.as_deref().or(arg(m, "location")),
            moved,
            key: one(m, "key"),
            named,
            hints: &hints,
        };
        match reader.ingest(&input) {
            Ok(Some(ingested)) => return Ok(Some(ingested)),
            Ok(None) => {}
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(moved) = redirect {
        warnings.warn(moved);
    }
    Err(match first_error {
        Some(e) => Error {
            status: if e.refused {
                Status::Refused
            } else {
                Status::Trouble
            },
            code: e.code,
            message: e.message,
            hints: e.hints,
            details: vec![],
        },
        None => unrecognised(),
    })
}
/// How messages name what `--from` gives (STYLE S4): a URL without its
/// query or fragment, which can hold a secret, a file by its name, and
/// standard input.
fn shown(from: &str) -> String {
    if obi::is_url(from) {
        text::public_url(from).into_owned()
    } else if from == "-" {
        "standard input".into()
    } else {
        text::name(from).into_owned()
    }
}

/// A description by URL, read with the kind's retrieval policy, and the warning that another host or port served it, which
/// waits for the description: its servers say what that moves. One behind
/// sign-in is fetched by a tool that can sign in and given on standard
/// input with its URL as its location.
fn fetch(
    url: &str,
    policy: Retrieval,
    sign_in: impl FnOnce() -> String,
) -> Result<(Bytes, Option<String>)> {
    let read = network::Session::default()
        .description(url, policy)
        .map_err(|failure| match &failure.reason {
            network::Reason::Gated { status, place } => {
                obi::gated_with_hint(place, *status, sign_in()).into()
            }
            _ => Error::from(obi::Problem::from(failure)),
        })?;
    let bytes = Bytes {
        bytes: read.fetched.bytes,
        size: read.length,
        location: Some(read.fetched.uri),
    };
    Ok((bytes, read.moved))
}

/// A description in a file, or on standard input, read to one byte past the
/// kinds' document limit; a file says its size.
fn local(from: &str, limit: usize) -> Result<Bytes> {
    let limit = limit as u64 + 1;
    let mut bytes = Vec::new();
    let size = if from == "-" {
        std::io::stdin()
            .lock()
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| {
                Error::usage(format!("cannot read standard input: {}", obi::reason(&e)))
            })?;
        None
    } else {
        let unread =
            |e: std::io::Error| Error::usage(crate::values::unreadable("--from", from, &e));
        let file = obi::open(from).map_err(unread)?;
        let size = file
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len());
        file.take(limit).read_to_end(&mut bytes).map_err(unread)?;
        size
    };
    Ok(Bytes {
        bytes,
        size,
        location: None,
    })
}

/// The code the built-in OpenAPI kinds refuse a source with whose data holds
/// a `location` and no `document`: the kinds read such a source by
/// dereferencing the location (OA31-011), which the adapter never does.
const UNFETCHED: &str = "openbindings.openapi.document-retrieval-unimplemented";

/// The way on after the OpenAPI kinds refuse a source that holds only a
/// location: `--from` fetches the description there and embeds it, with
/// the URL that served it as its location. `add` makes the `ob source add`
/// command from the `--from` it is given. None for another kind or
/// failure, or a location `--from` would not fetch.
pub(crate) fn unfetched(
    kind: &str,
    code: &str,
    data: Option<JsonRef<'_>>,
    add: impl FnOnce(&str) -> String,
) -> Option<String> {
    if crate::installed_kinds::builtins()
        .description_readers(Some(kind))
        .is_empty()
        || code != UNFETCHED
    {
        return None;
    }
    let location = data?.get("location")?.as_str()?;
    if !obi::is_url(location) {
        return None;
    }
    Some(crate::kinds::openapi_embedding_hint(
        &text::hint_url(location),
        add,
    ))
}

/// The hint after a description that refers to files a source does not
/// hold, which the OpenAPI kinds leave out and the adapter never fetches
/// (OA31-021): bundle them into one file with a widely used OpenAPI tool,
/// Redocly CLI, which publishers of split descriptions bundle them with
/// (Lichess's, in the adoption round), then add that file with the same
/// location, where relative servers still resolve. The location is shown
/// as a hint repeats a URL.
pub(super) fn bundle(obi: &str, key: &str, location: Option<&str>) -> String {
    let (same, location) = match location {
        Some(location) => (
            " with the same location",
            format!(" --location {}", text::hint_url(location)),
        ),
        None => ("", String::new()),
    };
    format!(
        "bundle the description and the files it refers to into one file, with a tool such as Redocly CLI (redocly bundle), then add that file{same}:\n    ob source add {} {} --from '<file>'{location} --replace",
        hint_document(obi),
        text::shell(key)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The matches of `ob source add` with `args`.
    fn add(args: &[&str]) -> ArgMatches {
        let words = ["ob", "source", "add"].iter().chain(args);
        let mut matches = crate::commands::root().try_get_matches_from(words).unwrap();
        while let Some((_, nested)) = matches.remove_subcommand() {
            matches = nested;
        }
        matches
    }

    fn redirected(
        moved: String,
        asked: &str,
        served: &str,
        server: &str,
        m: &ArgMatches,
    ) -> Warning {
        let bytes = format!(
            r#"{{"openapi":"3.1.0","info":{{"title":"Ledger","version":"1"}},"servers":[{{"url":"{server}"}}],"paths":{{"/ping":{{"get":{{"responses":{{"204":{{"description":"Done"}}}}}}}}}}}}"#
        );
        let input = DescriptionInput {
            from: asked,
            shown: asked,
            bytes: bytes.as_bytes(),
            size: None,
            location: Some(served),
            moved: Some(&moved),
            key: "ledger",
            named: None,
            hints: &Hints(m),
        };
        let reader = crate::installed_kinds::builtins().description_readers(None)[0];
        reader
            .ingest(&input)
            .unwrap()
            .unwrap()
            .warnings
            .into_iter()
            .next()
            .unwrap()
            .into()
    }

    #[test]
    fn from_without_a_builtin_reader_refuses_before_reading() {
        let m = add(&["doc", "s", "--from", "missing"]);
        let registry = crate::source_cases::test_registry();
        let error = ingest(&m, &Warnings::default(), &registry).err().unwrap();
        assert_eq!(
            error.message,
            "no built-in kind recognises missing as a source description; nothing was written"
        );
    }
    /// A description served by another origin moves the base its relative
    /// servers resolve against: the warning names the origin calls and
    /// their credentials go to, and the hint keeps the URL given as the
    /// location. Absolute servers move nothing, and keep the one sentence.
    #[test]
    fn a_redirect_that_moves_relative_servers_names_where_calls_go() {
        let moved = || {
            "http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect"
                .to_owned()
        };
        let served = "http://cdn.test/ledger.json";
        let m = add(&["cdn.obi.json", "ledger", "--from", "http://a.test/docs"]);
        let warning = redirected(moved(), "http://a.test/docs", served, "/v1", &m);
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect; that URL is source ledger's location, which its relative servers resolve against, so calls through them, and their credentials, go to http://cdn.test",
                "hint: to keep the URL given as the location, give the description on standard input with it as --location:",
                if cfg!(windows) {
                    "    curl.exe -fsSL http://a.test/docs |"
                } else {
                    "    curl -fsSL http://a.test/docs |"
                },
                "      ob source add cdn.obi.json ledger --from - --location http://a.test/docs",
            ]
        );
        // A URL given with a query is the placeholder, in both places.
        let m = add(&[
            "cdn.obi.json",
            "ledger",
            "--from",
            "http://a.test/docs?key=k",
            "--replace",
        ]);
        let warning = redirected(moved(), "http://a.test/docs?key=k", served, "/v1", &m);
        let lines = crate::output::lines(&[warning]).join("\n");
        assert!(lines.contains(" '<url>' |\n"), "{lines}");
        assert!(
            lines.ends_with("--from - --location '<url>' --replace"),
            "{lines}"
        );
        assert!(!lines.contains("key=k"), "{lines}");
        let warning = redirected(
            moved(),
            "http://a.test/docs",
            served,
            "https://api.test/v1",
            &m,
        );
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect"
            ]
        );
    }
}
