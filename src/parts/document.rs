use super::*;
use crate::{findings, json::quoted, obi::Loaded};
use openbindings::{Conformance, Document, Evidence, JsonKind, JsonLimits};
use std::collections::{HashMap, HashSet};

pub(super) fn load(argument: &str, editing: bool) -> Result<Loaded> {
    if obi::is_url(argument) {
        if editing {
            return Err(Error::usage("a document to change must be a path or -"));
        }
        let url =
            reqwest::Url::parse(argument).map_err(|_| Error::usage("invalid document URL"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::usage("a document URL cannot contain credentials"));
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            return rt.block_on(fetch(argument, url));
        }
    }
    Ok(obi::Reader::default().read(argument)?)
}

async fn fetch(argument: &str, url: reqwest::Url) -> Result<Loaded> {
    let mut response = reqwest::Client::builder()
        .build()
        .map_err(|_| Error::usage("cannot start HTTP client"))?
        .get(url)
        .send()
        .await
        .map_err(|_| Error::usage("cannot fetch the document URL"))?;
    let status = response.status();
    if matches!(status.as_u16(), 401 | 403) {
        return Err(Error::usage(format!(
            "the document URL asks for sign-in ({status})\nhint: fetch it with a tool that can sign in, then give ob the file or standard input"
        )));
    }
    if !status.is_success() {
        return Err(Error::usage(format!(
            "the document URL answered HTTP {status}"
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::usage("cannot read the HTTP response"))?
    {
        if bytes.len().saturating_add(chunk.len()) > JsonLimits::default().max_bytes {
            return Err(Error::usage("the document exceeds the SDK byte limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(obi::from_bytes(argument, bytes)?)
}

pub(super) struct Parts<'a> {
    pub loaded: &'a Loaded,
    pub argument: &'a str,
    pub doc: &'a Document,
    malformed: HashSet<String>,
    bindings: HashMap<&'a str, Vec<&'a str>>,
    dependencies: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Parts<'a> {
    pub fn new(loaded: &'a Loaded, argument: &'a str, editing: bool) -> Result<Self> {
        let report = loaded.validation.report();
        let doc = loaded
            .validation
            .document()
            .filter(|d| {
                report.evidence.get("OBI-01") == Some(&Evidence::Met)
                    && d.value().kind() == JsonKind::Object
            })
            .ok_or_else(|| {
                let first = findings::shown(loaded)
                    .first()
                    .map(|f| format!("\n  {}", f.line(&loaded.name)))
                    .unwrap_or_default();
                Error::usage(format!(
                    "cannot read {} as a document{first}\nhint: ob validate {} lists the findings",
                    text::visible(&loaded.name),
                    text::shell(argument)
                ))
            })?;
        if !editing && report.conclusion != Conformance::Conformant {
            let rules = report
                .evidence
                .iter()
                .filter(|(_, e)| matches!(e, Evidence::Violated | Evidence::Inconclusive))
                .map(|(&k, _)| k)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                io::stderr(),
                "warning: {} {} ({rules}); ob validate {} lists the findings",
                text::visible(&loaded.name),
                if report.conclusion == Conformance::NonConformant {
                    "does not conform"
                } else {
                    "is undetermined"
                },
                text::shell(argument)
            )?;
        }
        let mut malformed = HashSet::new();
        for finding in &report.findings {
            if finding.rule != "OBI-02" {
                continue;
            }
            if let Some(p) = finding
                .location
                .as_ref()
                .and_then(|l| l.pointer.as_ref())
                .and_then(|p| p.as_str())
            {
                let mut segments = p.split('/').skip(1);
                if let (Some(map), Some(key)) = (segments.next(), segments.next()) {
                    malformed.insert(format!("/{map}/{key}"));
                }
            }
        }
        let index = |map| {
            let mut index = HashMap::<&str, Vec<&str>>::new();
            for (key, entry) in members(doc.value().get(map)) {
                if let Some(op) = field(entry, "operation") {
                    index.entry(op).or_default().push(key);
                }
            }
            index
        };
        Ok(Self {
            loaded,
            argument,
            doc,
            malformed,
            bindings: index("bindings"),
            dependencies: index("dependencies"),
        })
    }

    pub fn root(&self) -> JsonRef<'a> {
        self.doc.value().view()
    }
    pub fn entries(&self, map: &str) -> impl Iterator<Item = (&'a str, JsonRef<'a>)> {
        members(self.root().get(map))
    }
    pub fn related(&self, map: &str, key: &str) -> &[&'a str] {
        let index = if map == "bindings" {
            &self.bindings
        } else {
            &self.dependencies
        };
        index.get(key).map(Vec::as_slice).unwrap_or_default()
    }
    pub fn bad(&self, map: &str, key: &str, v: JsonRef<'_>) -> bool {
        if v.kind() != JsonKind::Object {
            return true;
        }
        let report = self.loaded.validation.report();
        if report.evidence.get("OBI-02") != Some(&Evidence::Violated) {
            return false;
        }
        if self.malformed.contains(&path(&format!("/{map}"), key)) {
            return true;
        }
        // SDK finding retention does not change normative rule evidence. If the
        // row's position might have been omitted, ask the same fixed schema
        // about this row in isolation before displaying it as readable.
        report.findings_truncated && invalid_entry_shape(map, v)
    }
    pub fn kind(&self, binding: JsonRef<'_>) -> Option<&'a str> {
        field(
            self.root().get("sources")?.get(field(binding, "source")?)?,
            "kind",
        )
    }
    pub fn entry(&self, map: &str, key: &str, noun: &str) -> Result<JsonRef<'a>> {
        self.root()
            .get(map)
            .and_then(|m| m.get(key))
            .ok_or_else(|| {
                missing(
                    format!(
                        "no {noun} named {} in {}",
                        quoted(key),
                        text::visible(&self.loaded.name)
                    ),
                    key,
                    self.entries(map).map(|(k, _)| k),
                )
            })
    }

    pub fn identifying(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.entries("operations").filter_map(move |(k, v)| {
            (k == name || strings(v, "aliases").any(|a| a == name)).then_some(k)
        })
    }
    pub fn operation(&self, name: &str) -> Result<String> {
        if let Some(proof) = self.loaded.validation.conformant() {
            return Ok(crate::validate::operation(&proof, name, self.argument)?
                .key()
                .to_owned());
        }
        let mut matches = self.identifying(name);
        match (matches.next(), matches.next()) {
            (Some(key), None) => Ok(key.into()),
            (Some(a), Some(b)) => Err(Error::refused(format!(
                "{} identifies both {} and {} (OBI-05)",
                quoted(name),
                text::visible(a),
                text::visible(b)
            ))),
            _ => Err(missing(
                format!(
                    "no operation named {} in {}",
                    quoted(name),
                    text::visible(&self.loaded.name)
                ),
                name,
                self.entries("operations")
                    .flat_map(|(k, v)| std::iter::once(k).chain(strings(v, "aliases"))),
            )),
        }
    }
}

fn invalid_entry_shape(map: &str, value: JsonRef<'_>) -> bool {
    let mut stub = Document::new();
    if map != "operations" {
        let Ok(map_value) = openbindings::JsonValue::parse("{}") else {
            return true;
        };
        let Ok(doc) = stub.set(format!("/{map}").as_str(), &map_value) else {
            return true;
        };
        stub = doc;
    }
    stub.set(format!("/{map}/entry").as_str(), &value.to_owned())
        .ok()
        .and_then(|d| d.validate().ok())
        .is_none_or(|v| v.report().evidence.get("OBI-02") != Some(&Evidence::Met))
}

pub(super) fn missing<'a>(
    mut message: String,
    name: &str,
    keys: impl Iterator<Item = &'a str>,
) -> Error {
    let length = name.chars().count();
    if let Some((_, key)) = keys
        .filter(|k| k.len().abs_diff(name.len()) <= name.len())
        .map(|k| (crate::validate::distance(name, k), k))
        .filter(|(d, _)| *d <= length / 3)
        .min_by_key(|(d, _)| *d)
    {
        message.push_str(&format!("\nhint: did you mean {}?", text::visible(key)));
    }
    Error::usage(message)
}
