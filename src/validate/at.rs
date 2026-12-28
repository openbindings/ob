//! An OBI inside another file (`ob validate --at`, choice 74): the value at an
//! RFC 6901 pointer in each file, checked as an OBI of its own. The file is
//! read once and admitted as exact JSON, which keeps every token as spelled
//! and every repeated member; the value is found in it there, so its text is
//! exactly the file's bytes for it, and the place it begins is known. Its own
//! `openbindings` member declares its version (R2), its references resolve
//! within it (§7), and every place in it is shown as the file's
//! ([`Within`]).
use super::{Output, Wanted};
use crate::{
    exit::Status,
    findings::{self, Within},
    json::{Json, quoted},
    obi::{self, Loaded, Problem, Reader, Unread},
    text, values,
};
use openbindings::{JsonKind, JsonRef, JsonValue, Pointer};
use std::{io, sync::Arc};

/// Checks the OBI at each of `pointers` in the file `argument` names, in
/// order, one entry each. A file ob cannot read is one error for all its
/// entries; a pointer that identifies no one value is its entry's error.
pub(super) fn check(
    reader: &mut Reader<'_>,
    argument: &str,
    pointers: &[String],
    wanted: &Wanted<'_>,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    let carrier = match Carrier::read(reader, argument) {
        Ok(carrier) => carrier,
        Err(problem) => {
            output.fail(&problem)?;
            for pointer in pointers {
                output.not_checked(entry(argument, pointer), &problem)?;
            }
            return Ok(problem.status);
        }
    };
    let mut status = Status::Done;
    for pointer in pointers {
        status = status.and(match carrier.select(pointer) {
            Ok(loaded) => super::check_loaded(argument, &loaded, wanted, output)?,
            Err(problem) => output.problem(entry(argument, pointer), &problem)?,
        });
    }
    Ok(status)
}

/// The members an entry starts with: the document as given, and the pointer
/// `--at` gave (section 5).
pub(super) fn entry(argument: &str, pointer: &str) -> Vec<(&'static str, Json)> {
    vec![
        (
            "document",
            Json::string(obi::reported(argument).into_owned()),
        ),
        ("at", Json::string(pointer)),
    ]
}

/// A file read once and admitted as exact JSON.
struct Carrier {
    /// The file as messages name it ([`obi::shown_name`]).
    name: String,
    value: JsonValue,
}

impl Carrier {
    /// The file, under the admission limits a document is read under. A file
    /// that is not JSON, or passes one of them, is input ob cannot read.
    fn read(reader: &mut Reader<'_>, argument: &str) -> Result<Self, Problem> {
        let bytes = reader.bytes(argument)?;
        let name = obi::shown_name(argument).into_owned();
        let value = JsonValue::parse_owned_with_limits(bytes, crate::document_limits::json())
            .map_err(|error| {
                let shown = text::name(&name);
                if let Some(passed) = findings::admission_limit(error.code()) {
                    unread(
                        Unread::NotReadable,
                        format!("{shown} {} {}", passed.passes, passed.limit),
                    )
                    .hint(openbindings_cli::text::DOCUMENT_LIMIT_HINT.to_owned())
                } else {
                    let value = values::not_json(&shown, &error, 0);
                    let mut problem = unread(Unread::NotReadable, value.message);
                    problem.hints.extend(value.hint);
                    problem
                }
            })?;
        Ok(Self { name, value })
    }

    /// The OBI at `pointer`, judged as a document read from a file is: the
    /// same SDK call on its bytes, which are the file's for that value.
    fn select(&self, pointer: &str) -> Result<Loaded, Problem> {
        let pointer: Pointer = pointer.parse().expect("--at is checked as a JSON Pointer");
        let value = self.find(&pointer)?;
        let within = Within::new(pointer, &self.value.original_source(), &value.location());
        let text: Arc<[u8]> = value.text().as_bytes().into();
        let validation = crate::document_limits::validate(&text)
            .map_err(|refusal| obi::unsupported(&within.shown(&self.name), &refusal))?;
        Ok(Loaded {
            name: self.name.clone(),
            text,
            validation,
            within: Some(within),
            origin: None,
            by: None,
        })
    }

    /// The one value `pointer` identifies, as RFC 6901 evaluates it, step by
    /// step from the file's root. An object that holds the member a step
    /// names more than once leaves the pointer no one value to identify:
    /// RFC 8259 §4 leaves such an object's reading unpredictable, and jq and
    /// `JSON.parse` keep the last silently. A member repeated anywhere else
    /// is not on the way to the OBI, and one inside it is its OBI-01 finding.
    fn find(&self, pointer: &Pointer) -> Result<JsonRef<'_>, Problem> {
        let shown = text::name(&self.name);
        let missing = || {
            unread(
                Unread::NotFound,
                format!(
                    "{shown} has no value at {}",
                    text::visible(&pointer.to_string())
                ),
            )
            .hint(
                "give --at a pointer to an existing value or omit it to check the whole document"
                    .into(),
            )
        };
        let full = pointer.as_str().expect("an argument is Unicode text");
        let names = findings::segments(pointer).expect("an argument is Unicode text");
        let mut node = self.value.view();
        for (raw, name) in full.split('/').skip(1).zip(&names) {
            let step: Pointer = format!("/{raw}").parse().expect("a step of a pointer");
            if node.kind() == JsonKind::Object {
                let mut named = node
                    .members()
                    .into_iter()
                    .flatten()
                    .filter(|m| m.name.as_string().is_some_and(|n| n.eq_str(name)));
                if let (Some(_), Some(_)) = (named.next(), named.next()) {
                    let object = node.location().pointer.expect("a value has a pointer");
                    return Err(unread(
                        Unread::NotReadable,
                        format!(
                            "{shown} repeats the member {} in the object at {}, so {} identifies no one value",
                            quoted(name),
                            text::at(&object),
                            text::visible(full)
                        ),
                    ).hint("keep one member with that name or choose a different --at pointer".into()));
                }
            }
            node = node.at_pointer(&step).ok_or_else(missing)?;
        }
        Ok(node)
    }
}

/// Input ob cannot read: exit 2, with its code on the error line (R7).
fn unread(why: Unread, message: String) -> Problem {
    obi::unread(why, None, message)
}
