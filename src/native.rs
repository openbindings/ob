//! What --native selects: registered resources and the detailed report. No URI loader.
use crate::{
    exit::Status,
    install::interfaces::Origin,
    json::{Json, Members},
    obi::{self, Problem},
    run::Run,
    text,
};
use clap::ArgMatches;
use openbindings::{
    Conformance, SourceLocation,
    native_references::{self as nd, Entry, Limits, NativeResource, NativeResources},
};
use std::io::Read;

pub(crate) fn enabled(args: &ArgMatches) -> bool {
    args.try_get_one::<bool>("native").ok().flatten() == Some(&true)
}

fn configuration(message: String) -> Problem {
    Problem::new(Status::Trouble, "ERR_NATIVE_CONFIG", message)
}

// Read once per command and side. The SDK consumes an owned vector per assessment.
pub(crate) struct Inputs(NativeResources);

impl Inputs {
    pub(crate) fn read(args: &ArgMatches, other: bool, run: &Run) -> Result<Self, Problem> {
        let (file, absent) = if other {
            ("other-native-file", "other-native-absent")
        } else {
            ("native-file", "native-absent")
        };
        Self::load(args, file, Some(absent), run).map(Self)
    }

    pub(crate) fn schemas(
        args: &ArgMatches,
        run: &Run,
    ) -> Result<openbindings::ExternalSchemas, Problem> {
        let error = |message| Problem::new(Status::Trouble, "ERR_SCHEMA_CONFIG", message);
        let NativeResources::Supplied(items) = Self::load(args, "schema-file", None, run)? else {
            return Err(error(
                "external schema registrations exceed 256 files or 32 MiB".into(),
            ));
        };
        let mut schemas = Vec::new();
        for item in items {
            let NativeResource::Present { uri, bytes } = item else {
                unreachable!()
            };
            let document = openbindings::JsonValue::parse(bytes).map_err(|e| {
                error(format!(
                    "invalid schema at {}: {e}",
                    text::visible(&text::without_userinfo(&uri))
                ))
            })?;
            schemas.push(openbindings::ExternalSchema { uri, document });
        }
        openbindings::ExternalSchemas::new(schemas).map_err(|e| error(e.to_string()))
    }

    fn load(
        args: &ArgMatches,
        file: &str,
        absent: Option<&str>,
        run: &Run,
    ) -> Result<NativeResources, Problem> {
        let files = args
            .get_occurrences::<String>(file)
            .into_iter()
            .flatten()
            .map(|mut pair| (pair.next().unwrap(), pair.next().unwrap()))
            .collect::<Vec<_>>();
        let absent = absent
            .and_then(|name| args.get_many::<String>(name))
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let limits = Limits::default();
        let limited = || Ok(NativeResources::Limited);
        if files.len() + absent.len() > limits.max_resources {
            return limited();
        }
        let mut remaining = limits.max_resource_bytes;
        for uri in files.iter().map(|(uri, _)| uri).chain(absent.iter()) {
            let Some(left) = remaining.checked_sub(uri.len()) else {
                return limited();
            };
            remaining = left;
        }
        // Decline oversized sets before copying any representation. Also
        // bound actual reads in case a file grows between stat and read.
        let mut available = remaining as u64;
        for (_, path) in &files {
            if *path == "-" || obi::is_url(path) {
                return Err(configuration(format!("--{file} needs a local file")));
            }
            let meta =
                std::fs::metadata(run.path(path)).map_err(|e| obi::file_unreadable(path, &e))?;
            if !meta.is_file() {
                return Err(configuration(format!(
                    "{} must be a regular file",
                    text::name(path)
                )));
            }
            let Some(left) = available.checked_sub(meta.len()) else {
                return limited();
            };
            available = left;
        }
        let mut resources = Vec::new();
        for (uri, path) in files {
            let mut bytes = Vec::new();
            obi::open(run.path(path))
                .and_then(|f| f.take(remaining as u64 + 1).read_to_end(&mut bytes))
                .map_err(|e| obi::file_unreadable(path, &e))?;
            let Some(left) = remaining.checked_sub(bytes.len()) else {
                return limited();
            };
            remaining = left;
            resources.push(NativeResource::Present {
                uri: uri.clone(),
                bytes,
            });
        }
        resources.extend(
            absent
                .into_iter()
                .map(|uri| NativeResource::Absent { uri: uri.clone() }),
        );
        Ok(resources.into())
    }

    /// The assessment of a document, and where a registered interface's came from.
    pub(crate) fn assess(
        &self,
        path: &str,
        run: &Run,
    ) -> Result<(nd::Assessment, Option<Origin>), Problem> {
        if obi::is_url(path) {
            return Err(configuration("--native needs a local document or -".into()));
        }
        let (bytes, origin) = obi::local_bytes(path, run)?;
        let resources = match &self.0 {
            NativeResources::Limited => NativeResources::Limited,
            NativeResources::Supplied(items) => NativeResources::Supplied(
                items
                    .iter()
                    .map(|item| match item {
                        NativeResource::Present { uri, bytes } => NativeResource::Present {
                            uri: uri.clone(),
                            bytes: bytes.clone(),
                        },
                        NativeResource::Absent { uri } => {
                            NativeResource::Absent { uri: uri.clone() }
                        }
                    })
                    .collect(),
            ),
        };
        match nd::assess(&bytes, resources, Limits::default()) {
            Ok(assessment) => Ok((assessment, origin)),
            Err(nd::Error::Version(v)) => Err(obi::unsupported(&obi::label(path), &v)),
            Err(e @ nd::Error::Registration(_)) => Err(configuration(e.to_string())),
        }
    }
}

pub(crate) fn location(at: &SourceLocation) -> Json {
    let mut fields = vec![
        ("line", Json::Number(at.line)),
        ("byteColumn", Json::Number(at.byte_column)),
        ("offset", Json::Number(at.byte_offset)),
    ];
    if let Some(pointer) = &at.pointer {
        fields.push(("pointer", Json::Pointer(pointer.clone())));
    }
    Json::Line(fields)
}

fn coordinate(uri: Option<&str>, at: &SourceLocation) -> String {
    let pointer = at
        .pointer
        .as_ref()
        .map_or_else(String::new, |p| format!("#{p}"));
    format!(
        "{}{pointer} ({}:{})",
        text::without_userinfo(uri.unwrap_or("<consumer>")),
        at.line,
        at.byte_column
    )
}

pub(crate) fn finding(f: &nd::Finding) -> String {
    let place = f
        .location
        .as_ref()
        .map(|at| coordinate(f.uri.as_deref(), at))
        .unwrap_or_else(|| {
            text::without_userinfo(f.uri.as_deref().unwrap_or_default()).into_owned()
        });
    format!(
        "{} [{}] {place} {}",
        f.rule.unwrap_or(match f.status {
            openbindings::RuleStatus::Inconclusive => "incomplete",
            _ => "contradiction",
        }),
        f.code,
        f.message
    )
}

// Optional explanations have their own budget. Repeated use of a shared
// operation can multiply a nested example inventory many times.
#[derive(Default)]
pub(crate) struct Chains {
    pub(crate) rows: Vec<Json>,
    pub(crate) lines: Vec<String>,
    pub(crate) truncated: bool,
    bytes: usize,
    visited: usize,
}
impl Chains {
    pub(crate) fn add(&mut self, name: &str, chain: &nd::Chain<'_>) -> bool {
        self.visited += 1;
        if self.visited > Limits::default().max_hops {
            self.truncated = true;
            return false;
        }
        if chain.sites().len() == 1 && chain.stop().is_none() {
            return true;
        }
        let mut sites = Vec::new();
        let mut line = format!("{name}: ");
        for (uri, value) in chain.sites() {
            let at = value.location();
            let mut fields = vec![("location", location(&at))];
            if let Some(uri) = uri {
                fields.push(("uri", Json::string(uri)))
            }
            line.push_str(&coordinate(uri, &at));
            if let Some(reference) = value.get("$ref").and_then(|v| v.as_str()) {
                let shown = text::without_userinfo(&reference);
                line.push_str(&format!(" -> {shown} "));
                fields.push(("ref", Json::string(reference)));
            }
            sites.push(Json::Line(fields));
            if self.bytes + line.len() > Limits::default().max_pointer_bytes
                || self.rows.len() >= Limits::default().max_findings
            {
                self.truncated = true;
                return false;
            }
        }
        self.bytes += line.len();
        let mut row = vec![
            ("entry", Json::string(name)),
            ("sites", Json::Array(sites)),
            ("stopped", Json::Bool(chain.stop().is_some())),
        ];
        if let Some(stop) = chain.stop() {
            let reason = match stop {
                nd::Stop::Invalid(_) => "invalid",
                nd::Stop::Incomplete(_) => "incomplete",
            };
            row.push(("stop", Json::string(reason)));
            line.push_str(&format!("[{reason}]"));
        }
        self.lines.push(line);
        self.rows.push(Json::Object(row));
        true
    }
    pub(crate) fn collect(a: &nd::Assessment) -> Self {
        let mut result = Self::default();
        let Some(doc) = a.document() else {
            return result;
        };
        for map in ["operations", "sources", "bindings", "dependencies"] {
            for key in crate::names::keys(doc.value().view(), map) {
                let entry = match map {
                    "operations" => Entry::Operation(key),
                    "sources" => Entry::Source(key),
                    "bindings" => Entry::Binding(key),
                    _ => Entry::Dependency(key),
                };
                let Some(chain) = a.chain(entry) else {
                    continue;
                };
                let name = format!("{map}/{key}");
                if !result.add(&name, &chain) {
                    return result;
                }
                if map == "operations"
                    && chain.stop().is_none()
                    && let Some((_, op)) = chain.sites().last()
                    && let Some(examples) = op.get("examples").and_then(|v| v.members())
                {
                    for item in examples {
                        if let Some(ex) = item.name.as_str()
                            && let Some(path) = a.chain(Entry::Example(key, &ex))
                            && !result.add(&format!("{name}/examples/{ex}"), &path)
                        {
                            return result;
                        }
                    }
                }
            }
        }
        result
    }
}

pub(crate) fn conclusion(c: Conformance) -> &'static str {
    match c {
        Conformance::Conformant => "conformant",
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    }
}

pub(crate) fn first(path: &str) -> Members {
    vec![("document", Json::string(obi::reported(path).into_owned()))]
}

/// Domain commands need a proof. Missing evidence gets a distinct diagnostic
/// even when its first symptom is a nested lookup in a different file.
pub(crate) fn proof(
    args: &ArgMatches,
    path: &str,
    other: bool,
) -> Result<(openbindings::ConformantDocument, Option<Origin>), Problem> {
    let run = Run::default();
    let (a, origin) = Inputs::read(args, other, &run)?.assess(path, &run)?;
    if let Some(proof) = a.conformant() {
        return Ok((proof, origin));
    }
    let report = a.report();
    let (status, code) = match report.conclusion {
        Conformance::Undetermined => (Status::NoVerdict, "ERR_DOCUMENT_UNDETERMINED"),
        _ => (Status::Refused, "ERR_DOCUMENT_NON_CONFORMANT"),
    };
    let mut problem = Problem::new(
        status,
        code,
        format!("{} is {}", obi::label(path), conclusion(report.conclusion)),
    );
    for f in report.findings.iter().take(3) {
        problem
            .details
            .push(text::visible(&finding(f)).into_owned());
    }
    for line in Chains::collect(&a).lines.iter().take(3) {
        problem.details.push(text::visible(line).into_owned());
    }
    Err(problem.hint(
        "run ob validate --native with this document and its registrations for all findings".into(),
    ))
}

pub(crate) fn unsupported(message: String) -> Problem {
    Problem::new(
        Status::Refused,
        "ERR_UNSUPPORTED_NATIVE_REFERENCES",
        message,
    )
}
