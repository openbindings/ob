//! [NATIVE] The one native implementation both designs expose: judge one OBI
//! document, given as its bytes, under explicit admission limits, and return
//! its findings as `ob validate` groups and locates them (reference
//! src/findings.rs: document order, one finding per run, character columns).
//! No file path, terminal formatting or exit status is decided here, and the
//! SDK's messages are kept as the SDK gives them.
use openbindings::{
    Conformance, Evidence, Finding, JsonLimits, SourceLocation, ValueProblemDetails,
};

/// Admission limits for the judged document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentLimits {
    pub json: JsonLimits,
}

impl DocumentLimits {
    /// ob's admission byte limit (reference src/document_limits.rs `BYTES`).
    pub const OB_BYTES: usize = 72 << 20;

    /// The limits `ob validate` admits a document under: 72 MiB, 3,000,000
    /// nodes, and the SDK's default depth of 10,000 levels.
    pub fn ob_default() -> Self {
        Self::custom(Self::OB_BYTES, JsonLimits::default().max_depth, 3_000_000)
    }

    pub fn custom(max_bytes: usize, max_depth: usize, max_nodes: usize) -> Self {
        let mut json = JsonLimits::default();
        json.max_bytes = max_bytes;
        json.max_depth = max_depth;
        json.max_nodes = max_nodes;
        Self { json }
    }

    /// The bytes a host reads: one past the limit, as ob reads, so the SDK
    /// judges a longer text by its byte-limit finding without the rest.
    pub fn read_bound(&self) -> usize {
        self.json.max_bytes.saturating_add(1)
    }
}

/// The outcome: a judged document, or one from another line, never judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Validation {
    Judged(Judged),
    Unsupported {
        declared: String,
        supported_line: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judged {
    pub release: &'static str,
    pub revision: &'static str,
    pub conclusion: Conformance,
    /// Every rule's evidence, OBI-01 to OBI-16.
    pub evidence: Vec<(&'static str, Evidence)>,
    pub findings: Vec<Diagnostic>,
    pub observations: Vec<Diagnostic>,
    pub findings_truncated: bool,
}

/// One finding as ob counts it: a run of SDK findings that differ only in
/// their rule is one, as is the derived schema's required at one object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The run's rules in order, each once; one for most findings, none for
    /// an observation without a rule.
    pub rules: Vec<&'static str>,
    pub status: Evidence,
    pub code: &'static str,
    pub location: Option<Place>,
    /// The SDK's message for the run's first finding.
    pub message: String,
    /// Every SDK finding in the run, in order, so grouping drops nothing a
    /// program can use: each rule, message, keyword and details (such as
    /// each member a required misses). Empty for an observation, which is
    /// never grouped.
    pub parts: Vec<Part>,
}

/// One SDK finding within a run: what may differ between its findings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub rule: &'static str,
    pub message: String,
    pub keyword: Option<&'static str>,
    pub details: Option<ValueProblemDetails>,
}

/// A location as ob shows it: the SDK's pointer, line and byte offset, with
/// the column counted in characters of the line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub pointer: Option<String>,
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}

/// A native implementation as the hosts receive it: the operation it
/// implements, by a name the application OBI identifies, and its function.
#[derive(Clone, Copy)]
pub struct Implementation {
    pub operation: &'static str,
    pub run: fn(&[u8], &DocumentLimits) -> Validation,
}

/// The one implementation this trial supplies.
pub const VALIDATE_DOCUMENT: Implementation = Implementation {
    operation: "validateDocument",
    run: validate,
};

pub fn validate(bytes: &[u8], limits: &DocumentLimits) -> Validation {
    let validation = match openbindings::validate_document_with_limits(bytes, limits.json) {
        Ok(validation) => validation,
        Err(refusal) => {
            return Validation::Unsupported {
                declared: refusal.declared().to_owned(),
                supported_line: refusal.supported_line,
            };
        }
    };
    let report = validation.report();
    let mut sorted: Vec<&Finding> = report.findings.iter().collect();
    sorted.sort_by_key(|finding| {
        let offset = finding
            .location
            .as_ref()
            .map_or(usize::MAX, |at| at.byte_offset);
        (offset, finding.rule)
    });
    let mut findings: Vec<Diagnostic> = Vec::new();
    let mut previous: Option<&Finding> = None;
    for finding in sorted {
        let joins = previous.is_some_and(|previous| same_run(previous, finding));
        previous = Some(finding);
        let part = Part {
            rule: finding.rule,
            message: finding.message.clone(),
            keyword: finding.keyword,
            details: finding.details.clone(),
        };
        if joins {
            let run = findings.last_mut().expect("a run has begun");
            if run.rules.last() != Some(&finding.rule) {
                run.rules.push(finding.rule);
            }
            run.parts.push(part);
            continue;
        }
        findings.push(Diagnostic {
            rules: vec![finding.rule],
            status: finding.status,
            code: finding.code,
            location: finding.location.as_ref().map(|at| place(bytes, at)),
            message: finding.message.clone(),
            parts: vec![part],
        });
    }
    let observations = report
        .observations
        .iter()
        .map(|observation| Diagnostic {
            rules: observation.rule.into_iter().collect(),
            status: observation.status,
            code: observation.code,
            location: observation.location.as_ref().map(|at| place(bytes, at)),
            message: observation.message.clone(),
            parts: Vec::new(),
        })
        .collect();
    Validation::Judged(Judged {
        release: report.release,
        revision: report.revision,
        conclusion: report.conclusion,
        evidence: report
            .evidence
            .iter()
            .map(|(rule, evidence)| (*rule, *evidence))
            .collect(),
        findings,
        observations,
        findings_truncated: report.findings_truncated,
    })
}

/// ob's test for one run (reference src/findings.rs `runs`), on the SDK's
/// messages, which ob words anew before comparing.
fn same_run(a: &Finding, b: &Finding) -> bool {
    a.status == b.status
        && a.code == b.code
        && (a.message == b.message || (a.rule == b.rule && required(a) && required(b)))
        && match (&a.location, &b.location) {
            (Some(x), Some(y)) => x.byte_offset == y.byte_offset && x.pointer == y.pointer,
            (None, None) => true,
            _ => false,
        }
}

fn required(finding: &Finding) -> bool {
    finding.keyword == Some("required")
        && matches!(finding.details, Some(ValueProblemDetails::Required { .. }))
}

fn place(bytes: &[u8], at: &SourceLocation) -> Place {
    let end = at.byte_offset.min(bytes.len());
    let start = bytes[..end]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |i| i + 1);
    let column = String::from_utf8_lossy(&bytes[start..end]).chars().count() + 1;
    Place {
        pointer: at.pointer.as_ref().map(|pointer| {
            pointer
                .as_str()
                .map_or_else(|| pointer.to_string(), str::to_owned)
        }),
        line: at.line,
        column,
        offset: at.byte_offset,
    }
}
