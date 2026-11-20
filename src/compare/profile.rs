//! Adapt SDK slot outcomes to the report. No schema is compared by ob.
use super::*;
use openbindings::{JsonRef, ReferenceReport, ReferenceResolution};
use openbindings_schema_comparison as sdk;
pub(super) use sdk::{
    ComparisonContext, OperationRole as Role, PROFILE_IDENTIFIER as PROFILE, Verdict,
};

pub(super) struct Side {
    pub doc: ConformantDocument,
    pub context: ComparisonContext,
    pub name: String,
    pub argument: String,
}
impl Side {
    pub fn load(reader: &mut obi::Reader, arg: &str, edit: bool) -> Result<Self> {
        let loaded = read(reader, arg)?;
        let doc = proof(&loaded, arg, edit)?;
        let context = ComparisonContext::new(doc.document().value().clone());
        Ok(Self {
            doc,
            context,
            name: loaded.name,
            argument: arg.into(),
        })
    }
}
pub(super) struct Roles {
    consumed: BTreeSet<String>,
    fallback: Role,
}
impl Roles {
    pub fn new(doc: &ConformantDocument, fallback: &str) -> Self {
        Self {
            consumed: doc
                .dependencies()
                .into_iter()
                .flatten()
                .map(|d| d.operation_key().to_owned())
                .collect(),
            fallback: match fallback {
                "realized" => Role::Realized,
                "consumed" => Role::Consumed,
                _ => Role::Both,
            },
        }
    }
    pub fn get(&self, op: &Operation) -> Role {
        match (!op.bindings().is_empty(), self.consumed.contains(op.key())) {
            (true, true) => Role::Both,
            (true, false) => Role::Realized,
            (false, true) => Role::Consumed,
            _ => self.fallback,
        }
    }
}
pub(super) fn role_name(role: Role) -> &'static str {
    match role {
        Role::Realized => "realized",
        Role::Consumed => "consumed",
        Role::Both => "realized, consumed",
    }
}
pub(super) fn name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Compatible => "compatible",
        Verdict::Indeterminate => "indeterminate",
        Verdict::Incompatible => "incompatible",
    }
}
pub(super) fn status(verdict: Verdict) -> Status {
    match verdict {
        Verdict::Compatible => Status::Done,
        Verdict::Incompatible => Status::No,
        Verdict::Indeterminate => Status::NoVerdict,
    }
}

pub(super) struct Issue {
    pub kind: &'static str,
    pub detail: String,
    pub text: String,
    pub role: Option<Role>,
}
pub(super) struct Row {
    pub required: String,
    pub provided: Option<String>,
    pub identified_by_key: bool,
    pub roles: Vec<Role>,
    pub verdict: Verdict,
    pub issues: Vec<Issue>,
    /// Commands that let a comparison decide, such as ob schema bundle.
    pub hints: Vec<String>,
    error: bool,
}
impl Row {
    fn new(required: &str, provided: Option<&str>) -> Self {
        Self {
            required: required.into(),
            provided: provided.map(str::to_owned),
            identified_by_key: false,
            roles: vec![],
            verdict: Verdict::Compatible,
            issues: vec![],
            hints: vec![],
            error: false,
        }
    }
    pub fn label(&self) -> &'static str {
        if self.error && self.verdict != Verdict::Incompatible {
            "error"
        } else {
            name(self.verdict)
        }
    }
    pub fn checked_as(&self) -> String {
        self.roles
            .iter()
            .copied()
            .map(role_name)
            .collect::<Vec<_>>()
            .join(", ")
    }
    fn add(
        &mut self,
        slot: &str,
        result: &std::result::Result<sdk::Comparison, sdk::ComparisonFailure>,
        pair: &Pair<'_>,
        role: Role,
    ) {
        let (verdict, issue) = match result {
            Ok(c) if c.verdict() == Verdict::Compatible => return,
            Ok(c) => (c.verdict(), issue(slot, c, pair, role)),
            Err(error) => {
                self.error = true;
                let detail = if let Some((cause, hint)) = external(error, pair, role) {
                    self.hints.push(hint);
                    format!("{slot}: {cause}")
                } else {
                    let origin = error
                        .origin()
                        .map(|o| format!(" at {}", text::at(&o.pointer)))
                        .unwrap_or_default();
                    format!("{slot}: {error}{origin}")
                };
                (
                    Verdict::Indeterminate,
                    Issue {
                        kind: "comparison-error",
                        role: Some(role),
                        text: detail.clone(),
                        detail,
                    },
                )
            }
        };
        self.verdict = Verdict::collapse([self.verdict, verdict]);
        self.issues.push(issue);
    }
}
struct Pair<'a> {
    required: &'a Side,
    provided: &'a Side,
    target: Operation,
    candidate: Operation,
}

pub(super) fn interface(
    required: &Side,
    provided: &Side,
    keys: &BTreeSet<String>,
    roles: &Roles,
    dependency: bool,
) -> Result<Vec<Row>> {
    let answer = sdk::check_interface(
        &required.doc,
        &provided.doc,
        &required.context,
        &provided.context,
        &|op, matched| {
            (keys.is_empty() || keys.contains(op.key())).then(|| {
                if dependency {
                    Role::Realized
                } else {
                    matched.map_or(Role::Both, |m| roles.get(m))
                }
            })
        },
        &sdk::ComparisonLimits::default(),
    )
    .map_err(|e| {
        Error::Diagnostic(
            Status::NoVerdict,
            format!("error: cannot compare the documents: {e}"),
        )
    })?;
    let mut rows = Vec::<Row>::new();
    for checked in answer.operations() {
        let (key, provided_key) = (checked.required(), checked.provided());
        if rows
            .last()
            .is_none_or(|row| row.required != key || row.provided.as_deref() != provided_key)
        {
            rows.push(Row::new(key, provided_key));
        }
        let row = rows.last_mut().expect("a correspondence row");
        let (Some(key), Some(role)) = (provided_key, checked.role()) else {
            row.verdict = Verdict::Incompatible;
            row.issues.push(Issue {
                kind: "missing",
                role: None,
                detail: format!("no operation of {} carries {}", provided.name, row.required),
                text: String::new(),
            });
            continue;
        };
        let pair = Pair {
            required,
            provided,
            target: required
                .doc
                .operation(&row.required)
                .expect("SDK required key"),
            candidate: provided.doc.operation(key).expect("SDK provided key"),
        };
        row.identified_by_key = key == row.required
            || pair
                .target
                .aliases()
                .into_iter()
                .flatten()
                .any(|a| a == key);
        row.roles.push(role);
        for (slot, res) in [("output", checked.output()), ("input", checked.input())] {
            if let Some(res) = res {
                row.add(slot, res, &pair, role);
            }
        }
    }
    Ok(rows)
}

/// --onto names a pair whose names need not yet correspond. Select the same
/// two SDK directions as check_interface, retaining each document's context.
pub(super) fn explicit(
    required: &Side,
    target: Operation,
    provided: &Side,
    candidate: Operation,
    role: Role,
) -> Row {
    let mut row = Row::new(target.key(), Some(candidate.key()));
    let pair = Pair {
        required,
        provided,
        target,
        candidate,
    };
    for flow in [Role::Realized, Role::Consumed] {
        if role != Role::Both && flow != role {
            continue;
        }
        row.roles.push(flow);
        for (slot, direction) in [
            ("output", sdk::Direction::Output),
            ("input", sdk::Direction::Input),
        ] {
            let (Some(t), Some(c)) = (
                pair.target.value().get(slot),
                pair.candidate.value().get(slot),
            ) else {
                continue;
            };
            let (t, c) = (
                required.context.schema(t.to_owned()),
                provided.context.schema(c.to_owned()),
            );
            let (t, c) = if flow == Role::Consumed {
                (&c, &t)
            } else {
                (&t, &c)
            };
            row.add(
                slot,
                &sdk::compare(direction, t, c, &sdk::ComparisonLimits::default()),
                &pair,
                flow,
            );
        }
    }
    row
}

/// A target the SDK was not supplied is, in a conformant document, an
/// external schema, which ob never fetches for a check (choice 33). Name it
/// and the document that references it, and the command that embeds it.
fn external(
    error: &sdk::ComparisonFailure,
    pair: &Pair<'_>,
    role: Role,
) -> Option<(String, String)> {
    if error.kind() != sdk::ComparisonFailureKind::MissingReference {
        return None;
    }
    let origin = error.origin().filter(|o| o.retrieval_uri.is_none())?;
    // An explicit consumed check swaps the operands (see `explicit`).
    let swapped = role == Role::Consumed;
    let side = match error.side()? {
        sdk::ComparisonSide::Required => pair.required,
        sdk::ComparisonSide::Provided => pair.provided,
        sdk::ComparisonSide::Target if swapped => pair.provided,
        sdk::ComparisonSide::Target => pair.required,
        sdk::ComparisonSide::Candidate if swapped => pair.required,
        sdk::ComparisonSide::Candidate => pair.provided,
        _ => return None,
    };
    let ReferenceReport::Complete { references } = side.doc.document().references() else {
        return None;
    };
    let uri = references
        .into_iter()
        .find(|r| r.location.retrieval_uri.is_none() && r.location.pointer == origin.pointer)
        .and_then(|r| match r.resolution {
            ReferenceResolution::Unresolved { detail } => detail.resource_uri,
            _ => None,
        })?;
    let cause = format!(
        "{} references the external schema {} at {}, and ob does not fetch it",
        text::visible(&side.name),
        text::visible(&uri),
        text::at(&origin.pointer)
    );
    let hint = if obi::is_url(&side.argument) {
        format!(
            "ob fetch {} -o <file>, then ob schema bundle <file> embeds it",
            text::shell(&side.argument)
        )
    } else {
        format!(
            "ob schema bundle {} embeds it",
            text::document_argument(&side.argument)
        )
    };
    Some((cause, hint))
}

fn issue(slot: &str, c: &sdk::Comparison, pair: &Pair<'_>, role: Role) -> Issue {
    let reason = c.reason().unwrap_or("the profile supplied no reason");
    let plain = || plain_reason(reason, slot, pair, role);
    if c.verdict() == Verdict::Incompatible {
        let kind = if slot == "input" {
            "input_incompatible"
        } else {
            "output_incompatible"
        };
        return Issue {
            kind,
            role: Some(role),
            detail: reason.into(),
            text: format!("{slot}: {}", plain()),
        };
    }
    let (detail, plain) = boundary_wording(slot, reason, pair)
        .unwrap_or_else(|| (format!("{slot}: {reason}"), plain()));
    Issue {
        kind: c.finding().unwrap_or("unresolved"),
        role: Some(role),
        detail,
        text: format!("{slot}: {plain}"),
    }
}

fn plain_reason(reason: &str, slot: &str, pair: &Pair<'_>, role: Role) -> String {
    let (t, p, top, pop) = if role == Role::Consumed {
        (pair.provided, pair.required, &pair.candidate, &pair.target)
    } else {
        (pair.required, pair.provided, &pair.target, &pair.candidate)
    };
    if let Some(field) = reason
        .strip_prefix("required: candidate requires ")
        .and_then(|s| s.strip_suffix(" but target does not"))
    {
        return format!("{} requires {field}; {} does not", p.name, t.name);
    }
    for (side, other, a, b) in [
        ("target", "candidate", top, pop),
        ("candidate", "target", pop, top),
    ] {
        let Some(rest) = reason.strip_prefix(&format!("anyOf: {side} variant ")) else {
            continue;
        };
        let Some((index, suffix)) = rest.split_once(&format!(" has no compatible {other} variant"))
        else {
            continue;
        };
        if let Ok(i) = index.parse::<usize>()
            && let Some(n) = i.checked_add(1)
        {
            return format!(
                "alternative {n} of {}'s {slot} has no compatible alternative in {}'s {slot}{suffix}",
                a.key(),
                b.key()
            );
        }
    }
    reason.into()
}

/// Expand the SDK's boundary message only when the reported position is
/// directly present and its sole outside-profile keyword is unambiguous.
fn boundary_wording(slot: &str, reason: &str, pair: &Pair<'_>) -> Option<(String, String)> {
    let mut reason = reason;
    let mut pointer = String::new();
    while let Some(rest) = reason.strip_prefix("properties[") {
        let mut decoder = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let key = decoder.next()?.ok()?;
        reason = rest.get(decoder.byte_offset()..)?.strip_prefix("]: ")?;
        pointer.push_str(&format!("/properties/{}", escape(&key)));
    }
    if reason != "outside-profile: differing position has no profile decision rule" {
        return None;
    }
    let mut outside = BTreeSet::new();
    for op in [&pair.target, &pair.candidate] {
        let position = op.value().get(slot)?.at(&pointer)?;
        for m in position.members()? {
            let key = m.name.as_str()?;
            match key {
                "pattern" | "maxProperties" | "not" | "uniqueItems" => {
                    outside.insert(key);
                }
                // Simple literal schemas only: never attribute a normalized or
                // referenced boundary to a keyword guessed at another position.
                "type" | "properties" | "required" | "title" | "description" | "anyOf" => {}
                _ => return None,
            }
        }
    }
    if outside.len() != 1 {
        return None;
    }
    let why = format!("{} is outside the profile", outside.first()?);
    Some(if pointer.is_empty() {
        (format!("{slot}: {why}"), why)
    } else {
        (
            format!("{slot}, at {pointer}: {why}"),
            format!("{why}, at {pointer}"),
        )
    })
}

pub(super) fn identity(
    a: &Side,
    left: JsonRef<'_>,
    b: &Side,
    right: JsonRef<'_>,
) -> std::result::Result<bool, sdk::ComparisonFailure> {
    let l = a.context.schema(left.to_owned());
    let r = b.context.schema(right.to_owned());
    sdk::identical(Some(&l), Some(&r), &sdk::ComparisonLimits::default())
}
