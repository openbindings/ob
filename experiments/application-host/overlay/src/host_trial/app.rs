//! AC-16 trial, not an API: one selected application. An OBI and a separate
//! trusted authority are admitted together into rows, and those rows are all
//! there is: discovery lists them and a call looks a name up in them. Nothing
//! here parses arguments, reads files, renders or chooses an exit status, so
//! the ob executable and an in-process embedder use this same file.
//!
//! The OBI declares operations and says what they are. The authority says
//! which are exposed, under what name, and by which implementation. The
//! embedder's own code says which implementations exist. No one of the three
//! can stand in for another.
use crate::ob_validate_host::{self, Outcome, admit};
use openbindings::{JsonLimits, JsonRef, JsonValue};
use openbindings_kind_description::CancellationToken;

/// The longest authority admitted. A caller that reads one need read no more
/// than a byte past it.
pub const AUTHORITY_BYTES: usize = 64 << 10;
const ROWS: usize = 64;
const NAME_BYTES: usize = 64;
const TEXT_BYTES: usize = 8 << 20;

/// An implementation the embedder's own code permits an authority to name.
#[derive(Clone, Copy)]
pub struct Native {
    pub id: &'static str,
    pub input_bytes: usize,
    pub run: fn(&[u8], &CancellationToken) -> Result<Answer, Stopped>,
}

pub enum Answer {
    Validation(Box<Outcome>),
    Text(String),
}

/// Why a call has no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Not started: the input is longer than the implementation takes.
    TooLong {
        limit: usize,
    },
    /// Cancelled before it started, or by an implementation that saw it.
    Cancelled,
    Failed(String),
}

/// Why a selection is refused, before anything can be listed or run.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The OBI is unsupported, non-conformant or undetermined.
    Obi(ob_validate_host::Refusal),
    /// The authority is not the closed JSON it has to be.
    Authority(String),
    /// Not a name a row can have.
    Name(String),
    /// A name, or an operation, given twice.
    Repeated(String),
    /// Not the exact key of an operation the OBI declares. An alias is not one.
    Undeclared(String),
    /// A name the OBI gives, as key or alias, to an operation other than the
    /// one exposed under it. `operation` is the key of that other one.
    Contradicted { name: String, operation: String },
    /// Not exactly one of the permitted implementations.
    Unpermitted(String),
}

/// One exposed operation.
pub struct Row {
    pub name: String,
    /// Its key in the OBI.
    pub operation: String,
    /// The OBI's text, as given: a caller that shows it escapes it.
    pub description: Option<String>,
    native: Native,
}

pub struct Selected {
    rows: Vec<Row>,
}

/// Admit an application whole, or refuse it whole. A long-lived embedder
/// rebinds by selecting again and replacing what it holds only on success.
pub fn select(obi: &[u8], authority: &[u8], permitted: &[Native]) -> Result<Selected, Refusal> {
    let obi = admit(obi).map_err(Refusal::Obi)?;
    let mut rows: Vec<Row> = Vec::new();
    for [name, operation, id] in grants(authority)? {
        if !is_name(&name) {
            return Err(Refusal::Name(name));
        }
        if rows.iter().any(|row| row.name == name) {
            return Err(Refusal::Repeated(name));
        }
        let Some(declared) = obi.operation(&operation) else {
            return Err(Refusal::Undeclared(operation));
        };
        // The OBI's own names bind nothing here. They only may not say one
        // operation where the authority says another, exposed or not.
        if let Some(named) = obi.operation_identified_by(&name)
            && named.key() != declared.key()
        {
            return Err(Refusal::Contradicted {
                name,
                operation: named.key().to_owned(),
            });
        }
        if rows.iter().any(|row| row.operation == operation) {
            return Err(Refusal::Repeated(operation));
        }
        let mut supplied = permitted.iter().filter(|native| native.id == id);
        let (Some(native), None) = (supplied.next(), supplied.next()) else {
            return Err(Refusal::Unpermitted(id));
        };
        rows.push(Row {
            name,
            description: declared.description().map(|text| text.into_owned()),
            operation,
            native: *native,
        });
    }
    Ok(Selected { rows })
}

impl Selected {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row(&self, name: &str) -> Option<&Row> {
        self.rows.iter().find(|row| row.name == name)
    }
}

impl Row {
    /// The ID of the implementation a call runs, for whoever audits the
    /// selection. It says which code was chosen, not that the code does what
    /// the OBI describes: nothing here can tell.
    pub fn implementation(&self) -> &'static str {
        self.native.id
    }

    /// Run the implementation once on the bytes as given. No schema of the
    /// OBI's is applied, and nothing is retried or tried elsewhere. An answer
    /// reached is given even if `control` was cancelled meanwhile.
    pub fn call(&self, input: &[u8], control: &CancellationToken) -> Result<Answer, Stopped> {
        let limit = self.native.input_bytes;
        if input.len() > limit {
            return Err(Stopped::TooLong { limit });
        }
        if control.is_cancelled() {
            return Err(Stopped::Cancelled);
        }
        let answer = (self.native.run)(input, control)?;
        match &answer {
            Answer::Text(text) if text.len() > TEXT_BYTES => Err(Stopped::Failed(format!(
                "the answer is longer than {TEXT_BYTES} bytes"
            ))),
            _ => Ok(answer),
        }
    }
}

const FIELDS: [&str; 3] = ["name", "operation", "native"];

/// `{"expose": [{"name", "operation", "native"}, ...]}` and nothing else.
fn grants(authority: &[u8]) -> Result<Vec<[String; 3]>, Refusal> {
    let refused = |why: &str| Refusal::Authority(why.to_owned());
    let mut limits = JsonLimits::default();
    limits.max_bytes = AUTHORITY_BYTES;
    limits.max_depth = 8;
    limits.max_nodes = 1 << 12;
    let value = JsonValue::parse_with_limits(authority, limits)
        .map_err(|error| Refusal::Authority(format!("not admissible JSON ({})", error.code())))?;
    if value.has_duplicate_names() {
        return Err(refused("a member name is repeated"));
    }
    let root = value.view();
    closed(root, &["expose"])?;
    let rows = root
        .get("expose")
        .and_then(|rows| rows.elements())
        .ok_or_else(|| refused("expose must be an array"))?;
    if !(1..=ROWS).contains(&rows.len()) {
        return Err(Refusal::Authority(format!(
            "expose must have 1 to {ROWS} entries"
        )));
    }
    rows.map(|row| {
        closed(row, &FIELDS)?;
        let text = |field: &str| {
            row.get(field)
                .and_then(|value| value.as_str())
                .map(|value| value.into_owned())
                .ok_or_else(|| Refusal::Authority(format!("{field} must be a string")))
        };
        Ok([text(FIELDS[0])?, text(FIELDS[1])?, text(FIELDS[2])?])
    })
    .collect()
}

fn closed(value: JsonRef<'_>, fields: &[&str]) -> Result<(), Refusal> {
    let mut members = value
        .members()
        .ok_or_else(|| Refusal::Authority("an object is expected".to_owned()))?;
    let known = members.all(|member| {
        member
            .name
            .as_str()
            .is_some_and(|name| fields.contains(&&*name))
    });
    known.then_some(()).ok_or_else(|| {
        Refusal::Authority(format!(
            "an object has a field other than {}",
            fields.join(", ")
        ))
    })
}

/// Lowercase ASCII words joined by hyphens, so no name reads as an option.
fn is_name(name: &str) -> bool {
    name.len() <= NAME_BYTES
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
