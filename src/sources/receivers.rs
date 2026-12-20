//! Optional first-party discovery. No pull, registration lookup, context or transport.
use super::*;
use openbindings_openapi::{
    Cancellation, ErrorKind, KIND_30, KIND_31, KIND_32, OpenApi,
    diagnostics::Code,
    receivers::{Inventory, Parent, Site},
};

pub(super) fn run(m: &ArgMatches, io: &mut Output, warnings: &Warnings) -> Result<Status> {
    let path = one(m, "obi");
    if obi::is_url(path) {
        return Err(Error::usage(
            "receiver discovery takes a local document or -",
        ));
    }
    let proof = if crate::native::enabled(m) {
        crate::native::proof(m, path, false)?
    } else {
        let loaded = document::read(path)?;
        loaded.validation.conformant().ok_or_else(|| {
            let cause = diagnosis(&loaded).unwrap_or_else(|| "no document proof".into());
            if loaded.validation.report().conclusion == Conformance::Undetermined {
                Error::new(Status::NoVerdict, cause).coded("ERR_DOCUMENT_UNDETERMINED")
            } else {
                Error::refuse(cause).coded("ERR_DOCUMENT_NON_CONFORMANT")
            }
        })?
    };
    let key = one(m, "key");
    let source = proof
        .source(key)
        .ok_or_else(|| Error::usage(format!("no source named {}", json::quoted(key))))?;
    let kind = source.kind();
    if !matches!(kind.as_ref(), KIND_30 | KIND_31 | KIND_32) {
        return Err(Error::refuse(
            "receiver discovery supports only the built-in OpenAPI 3.x kinds",
        ));
    }
    let data = source
        .data()
        .filter(|d| d.get("document").is_some())
        .ok_or_else(|| {
            Error::refuse("receiver discovery needs an embedded description")
                .hint("supply the description or a reviewed bundle with ob source add --from FILE")
        })?;
    let kind = kind.into_owned();
    let key = key.to_owned();
    let closing = (one(m, "format") == "json").then(|| json::closing(warnings));
    let cancel = Cancellation::default();
    let worker = cancel.clone();
    let (status, bytes) = runtime()?.block_on(async move {
        let job =
            tokio::task::spawn_blocking(move || inspect(&kind, &data, &key, closing, &worker));
        #[cfg(unix)]
        let listen = crate::signals::default_action(libc::SIGINT).is_some();
        #[cfg(not(unix))]
        let listen = true;
        tokio::select! {
            biased;
            signal = tokio::signal::ctrl_c(), if listen => {
                cancel.cancel();
                signal?;
                Err(Error::new(Status::Cancelled, "receiver discovery interrupted"))
            }
            result = job => result.map_err(io::Error::other)?,
        }
    })?;
    io.written.push(Chunk::Text(Fd::Out, bytes));
    Ok(status)
}

fn inspect(
    kind: &str,
    data: &JsonValue,
    key: &str,
    closing: Option<String>,
    cancel: &Cancellation,
) -> Result<(Status, Vec<u8>)> {
    let options = crate::kinds::openapi_options();
    let mut output = Bounded {
        out: Vec::new(),
        remaining: options.result_bytes,
        cancel,
    };
    let inventory = OpenApi::new(options)
        .and_then(|api| api.receivers(kind, data, cancel))
        .map_err(|e| {
            let status = match e.kind() {
                ErrorKind::Cancelled => Status::Cancelled,
                ErrorKind::Limit => Status::NoVerdict,
                _ => Status::Refused,
            };
            Error::new(
                status,
                format!("cannot inspect receiver declarations ({})", e.code()),
            )
            .coded(e.code())
        })?;
    let status = if inventory.deferred.is_empty() {
        Status::Done
    } else {
        Status::NoVerdict
    };
    let result = if let Some(closing) = closing {
        report(&mut output, key, inventory, &closing)
    } else {
        show(&mut output, key, &inventory)
    };
    if cancel.is_cancelled() {
        return Err(Error::new(
            Status::Cancelled,
            "receiver discovery interrupted",
        ));
    }
    result.map_err(|_| {
        Error::new(
            Status::NoVerdict,
            "receiver report exceeds the output byte limit",
        )
        .coded("ERR_REPORT_LIMIT")
    })?;
    Ok((status, output.out))
}

// Source commands withhold stdout on failure. Enforce a separate budget on the
// escaped report, including repeated labels, punctuation and diagnostics.
struct Bounded<'a> {
    out: Vec<u8>,
    cancel: &'a Cancellation,
    remaining: usize,
}
impl Write for Bounded<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("report limit"))?;
        self.out.write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn reason(code: Code) -> &'static str {
    match code {
        Code::ReferenceCycle => "reference cycle",
        Code::MissingResourceBase => "relative reference needs a base URI",
        Code::MissingReference => "missing reference target",
        Code::ResourceUnavailable | Code::ExternalReference => "resource not supplied",
        Code::ResourceLayoutRequired => "missing resource layout",
        Code::InvalidReference | Code::InvalidPointer => "malformed reference",
        Code::AmbiguousReference => "conflicting declarations",
        Code::WrongReferenceKind => "reference role not established by the reader",
        Code::InvalidDeclaration => "invalid declaration",
        Code::Limit => "resolution limit reached",
        Code::ReferencedEditionMismatch => "referenced edition differs",
        _ => "reader could not resolve this site",
    }
}

fn show(out: &mut impl Write, key: &str, inv: &Inventory) -> io::Result<()> {
    use json::quoted;
    writeln!(out, "Source {} ({})", quoted(key), inv.kind)?;
    writeln!(
        out,
        "{} declarations, {} methods, {} deferred. Value contracts unassessed.",
        inv.declarations.len(),
        inv.methods.len(),
        inv.deferred.len()
    )?;
    for (i, d) in inv.declarations.iter().enumerate() {
        write!(out, "Declaration {i}  ")?;
        match &d.parent {
            None => write!(out, "webhook")?,
            Some(Parent::Path { path, method, .. }) => {
                write!(out, "callback on {method} {}", quoted(path))?
            }
            Some(Parent::Receiver(method)) => write!(out, "callback on method {method}")?,
        }
        writeln!(out, " {}", quoted(&d.name))?;
    }
    for (i, m) in inv.methods.iter().enumerate() {
        write!(
            out,
            "Method {i}  {} for declaration {}",
            m.method, m.declaration
        )?;
        if let Some(expr) = &m.expression {
            write!(out, " at {}", quoted(expr))?;
        }
        writeln!(out)?;
    }
    for d in &inv.deferred {
        writeln!(
            out,
            "Deferred in resource {} at {}  {}",
            d.site.resource,
            quoted(&d.site.pointer),
            reason(d.code)
        )?;
    }
    Ok(())
}

fn site(s: Site) -> Json {
    Json::Line(vec![
        ("resource", Json::Number(s.resource)),
        ("pointer", Json::string(s.pointer)),
    ])
}

// Render one record at a time. Cross-links are zero-based indices in this report.
fn report(out: &mut impl Write, key: &str, inv: Inventory, closing: &str) -> io::Result<()> {
    writeln!(
        out,
        "{{\n  \"formatVersion\": 1,\n  \"source\": {},\n  \"kind\": {},\n  \"complete\": {},\n  \"valueContracts\": \"unassessed\",",
        json::quoted(key),
        json::quoted(inv.kind),
        inv.deferred.is_empty()
    )?;
    fn rows(
        out: &mut impl Write,
        name: &str,
        entries: impl Iterator<Item = Json>,
    ) -> io::Result<()> {
        write!(out, "  \"{name}\": [")?;
        let mut empty = true;
        for row in entries {
            if !empty {
                write!(out, ",")?;
            }
            write!(out, "\n    {}", json::member_text(&row, 2))?;
            empty = false;
        }
        if !empty {
            write!(out, "\n  ")?;
        }
        write!(out, "]")
    }
    rows(
        out,
        "declarations",
        inv.declarations.into_iter().map(|d| {
            let mut fields = vec![("name", Json::string(d.name)), ("site", site(d.site))];
            match d.parent {
                None => fields.push(("role", Json::string("webhook"))),
                Some(parent) => {
                    fields.push(("role", Json::string("callback")));
                    fields.push((
                        "parent",
                        match parent {
                            Parent::Path {
                                path,
                                method,
                                site: s,
                            } => Json::Object(vec![
                                ("path", Json::string(path)),
                                ("method", Json::string(method)),
                                ("site", site(s)),
                            ]),
                            Parent::Receiver(index) => {
                                Json::Line(vec![("receiver", Json::Number(index))])
                            }
                        },
                    ));
                }
            }
            Json::Object(fields)
        }),
    )?;
    writeln!(out, ",")?;
    rows(
        out,
        "methods",
        inv.methods.into_iter().map(|m| {
            let mut fields = vec![
                ("declaration", Json::Number(m.declaration)),
                ("method", Json::string(m.method)),
                ("pathItem", site(m.path_item)),
                ("site", site(m.site)),
            ];
            if let Some(expression) = m.expression {
                fields.push(("expression", Json::string(expression)));
            }
            if let Some(params) = m.path_parameters {
                fields.push(("pathParameters", site(params)));
            }
            if let Some(params) = m.operation_parameters {
                fields.push(("operationParameters", site(params)));
            }
            Json::Object(fields)
        }),
    )?;
    writeln!(out, ",")?;
    rows(
        out,
        "deferred",
        inv.deferred.into_iter().map(|d| {
            let mut fields = vec![
                ("site", site(d.site)),
                ("reason", Json::string(reason(d.code))),
            ];
            if let Some(index) = d.declaration {
                fields.push(("declaration", Json::Number(index)));
            }
            Json::Object(fields)
        }),
    )?;
    out.write_all(closing.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_command_does_not_initialize_any_providers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("api.json");
        std::fs::write(&file,r#"{"openbindings":"0.2.0","operations":{},"sources":{"svc":{"kind":"local.openapi-3.1.r3","data":{"document":{"openapi":"3.1.0","paths":{}}}}}}"#).unwrap();
        let root = crate::commands::root()
            .try_get_matches_from(["ob", "source", "receivers", file.to_str().unwrap(), "svc"])
            .unwrap();
        let args = root
            .subcommand_matches("source")
            .unwrap()
            .subcommand_matches("receivers")
            .unwrap();
        let mut output = Output::default();
        assert_eq!(
            execute(
                CommandId::SourceReceivers,
                args,
                &|_| panic!("provider registry"),
                &mut output,
                &Warnings::default()
            ),
            Status::Done
        );
    }

    #[test]
    fn escaped_report_must_fit_the_output_budget() {
        let cancel = Cancellation::default();
        let mut out = Bounded {
            cancel: &cancel,
            out: vec![],
            remaining: 5,
        };
        assert!(out.write_all(json::quoted("\u{1b}").as_bytes()).is_err());
        assert!(out.out.is_empty());
        cancel.cancel();
        assert!(out.write_all(b"a").is_err());
    }
}
