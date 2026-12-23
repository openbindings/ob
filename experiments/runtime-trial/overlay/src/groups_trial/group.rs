//! PD-8 trial, not an API: one named group. An OBI and separate trusted
//! grants are admitted together into rows, for the built-in groups and
//! registered ones alike. Help is made from the rows and a call is looked up
//! in them, so nothing runs that is not listed. A listed call can still be
//! refused, when its OBI's bindings go beyond its grant, and fails when it
//! needs a binding and its OBI declares none.
//!
//! The OBI says what operations are. The grants say which are exposed, under
//! what name and by which primitive. The host says which primitives the
//! grants may name. A group's name, and the names in its OBI, permit nothing.
use super::natives::{Native, Run};
use crate::document_limits;
use openbindings::{Conformance, JsonLimits, JsonRef, JsonValue};
use sha2::{Digest, Sha256};
use std::fmt;

pub(super) const OBI_BYTES: usize = 1 << 20;
pub(super) const GRANTS_BYTES: usize = 64 << 10;
const ROWS: usize = 64;
const NAME_BYTES: usize = 64;
/// How [admit] ends its refusal of a primitive that is not permitted.
pub(super) const UNGRANTABLE: &str = "is not a primitive it can be granted";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Revision {
    BuiltIn,
    Registered(u64),
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BuiltIn => f.write_str("built in"),
            Self::Registered(number) => write!(f, "revision {number}"),
        }
    }
}

/// One exposed operation.
#[derive(Debug)]
pub(super) struct Row {
    pub(super) command: String,
    /// Its key in the group's own OBI. Another group can have the same key.
    pub(super) operation: String,
    /// The OBI's text, as given: what shows it escapes it.
    pub(super) description: Option<String>,
    pub(super) native: &'static Native,
    /// Whether the SDK follows the OBI's bindings to do this. It is so for
    /// every text primitive of an OBI that has any binding, even where the
    /// operation has none and the call can only fail, and for one that only
    /// the shared registry has. It is settled here so that no failure of a
    /// call can change it.
    pub(super) bound: bool,
    /// Whether the OBI declares a binding of the operation, usable or not.
    /// Help says so, and no call asks.
    pub(super) declares_binding: bool,
}

impl Row {
    /// Whether its call needs a binding that the OBI does not declare.
    pub(super) fn lacks_binding(&self) -> bool {
        self.bound && !self.declares_binding
    }
}

#[derive(Debug)]
pub(super) struct Group {
    pub(super) name: String,
    pub(super) revision: Revision,
    /// The texts admitted, as given.
    pub(super) obi: String,
    pub(super) grants: String,
    pub(super) rows: Vec<Row>,
}

impl Group {
    pub(super) fn row(&self, command: &str) -> Option<&Row> {
        self.rows.iter().find(|row| row.command == command)
    }

    pub(super) fn summary(&self) -> Summary {
        Summary {
            revision: self.revision,
            commands: self.rows.len(),
            obi: digest(&self.obi),
            grants: digest(&self.grants),
        }
    }
}

/// What every help page and detailed list that shows a group says of it,
/// derived once. As text it is the group's line in a list of them.
pub(super) struct Summary {
    revision: Revision,
    commands: usize,
    obi: String,
    grants: String,
}

impl Summary {
    /// The lines that its line in a list leaves out.
    pub(super) fn details(&self) -> [String; 3] {
        let origin = match self.revision {
            Revision::BuiltIn => "embedded in this build of ob",
            Revision::Registered(_) => "registered",
        };
        [
            format!("Origin: {origin}"),
            format!("OBI: sha256:{}", self.obi),
            format!("Grants: sha256:{}", self.grants),
        ]
    }

    /// The lines of the group called `name` where a list has the details too.
    pub(super) fn entry(&self, name: &str) -> [String; 4] {
        let [origin, obi, grants] = self.details().map(|line| format!("  {line}"));
        [format!("{name}: {self}"), origin, obi, grants]
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {} commands", self.revision, self.commands)
    }
}

pub(super) fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// Admit a group whole, or say why not. `permitted` is all that its grants
/// can name.
pub(super) fn admit(
    name: &str,
    revision: Revision,
    obi: String,
    grants: String,
    permitted: &[&'static [Native]],
) -> Result<Group, String> {
    let validation = document_limits::validate(obi.as_bytes()).map_err(|refusal| {
        format!(
            "its OBI declares OpenBindings {:?}, which this ob does not read",
            refusal.declared()
        )
    })?;
    let conclusion = validation.report().conclusion;
    let document = validation.conformant().ok_or_else(|| {
        if conclusion == Conformance::Undetermined {
            "the conformance of its OBI is undetermined".to_owned()
        } else {
            "its OBI is not conformant".to_owned()
        }
    })?;
    let has_bindings = document
        .bindings()
        .is_some_and(|bindings| !bindings.is_empty());
    let mut rows: Vec<Row> = Vec::new();
    for [command, operation, id] in exposed(grants.as_bytes())? {
        if !is_name(&command) || command == "help" {
            return Err(format!("{command:?} cannot be a command name"));
        }
        if rows.iter().any(|row| row.command == command) {
            return Err(format!("{command:?} is exposed twice"));
        }
        let declared = document
            .operation(&operation)
            .ok_or_else(|| format!("{operation:?} is not the key of an operation it declares"))?;
        // A key or alias binds nothing here. It only may not say one
        // operation where the grants say another, exposed or not.
        if let Some(named) = document.operation_identified_by(&command)
            && named.key() != declared.key()
        {
            return Err(format!(
                "{command:?} is its OBI's name for another operation, {:?}",
                named.key()
            ));
        }
        if rows.iter().any(|row| row.operation == operation) {
            return Err(format!("{operation:?} is exposed twice"));
        }
        let native = permitted
            .iter()
            .flat_map(|natives| natives.iter())
            .find(|native| native.id == id)
            .ok_or_else(|| format!("{id:?} {UNGRANTABLE}"))?;
        rows.push(Row {
            command,
            description: declared.description().map(|text| text.into_owned()),
            operation,
            native,
            bound: match native.run {
                Run::Text(..) => has_bindings,
                Run::Shared(_) => true,
                Run::Registry(_) | Run::Runtime(_) => false,
            },
            declares_binding: !declared.bindings().is_empty(),
        });
    }
    Ok(Group {
        name: name.to_owned(),
        revision,
        obi,
        grants,
        rows,
    })
}

const FIELDS: [&str; 3] = ["name", "operation", "native"];

/// The grants, `{"expose": [{"name", "operation", "native"}, ...]}` and
/// nothing else: the shape of AC-16's authority.
fn exposed(grants: &[u8]) -> Result<Vec<[String; 3]>, String> {
    let mut limits = JsonLimits::default();
    limits.max_bytes = GRANTS_BYTES;
    limits.max_depth = 8;
    limits.max_nodes = 1 << 12;
    let value = JsonValue::parse_with_limits(grants, limits)
        .map_err(|error| format!("its grants are not admissible JSON ({})", error.code()))?;
    if value.has_duplicate_names() {
        return Err("its grants repeat a member name".to_owned());
    }
    let root = value.view();
    closed(root, &["expose"])?;
    let rows = root
        .get("expose")
        .and_then(|rows| rows.elements())
        .ok_or("expose must be an array in its grants")?;
    if !(1..=ROWS).contains(&rows.len()) {
        return Err(format!("its grants must expose 1 to {ROWS} operations"));
    }
    rows.map(|row| {
        closed(row, &FIELDS)?;
        let text = |field: &str| {
            row.get(field)
                .and_then(|value| value.as_str())
                .map(|value| value.into_owned())
                .ok_or_else(|| format!("{field} must be a string in its grants"))
        };
        Ok([text(FIELDS[0])?, text(FIELDS[1])?, text(FIELDS[2])?])
    })
    .collect()
}

fn closed(value: JsonRef<'_>, fields: &[&str]) -> Result<(), String> {
    let mut members = value
        .members()
        .ok_or("its grants need an object where they have another value")?;
    let known = members.all(|member| {
        member
            .name
            .as_str()
            .is_some_and(|name| fields.contains(&&*name))
    });
    known.then_some(()).ok_or_else(|| {
        format!(
            "its grants have a field other than {} in an object",
            fields.join(", ")
        )
    })
}

/// Lowercase ASCII letters, digits and hyphens after a first letter: never
/// an option, a path or the same name as another on any file system.
pub(super) fn is_name(name: &str) -> bool {
    name.len() <= NAME_BYTES
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
