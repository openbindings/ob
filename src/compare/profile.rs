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
    /// The argument's placeholder in a copyable command (STYLE S6).
    pub placeholder: &'static str,
}
impl Side {
    pub fn load(reader: &mut obi::Reader, arg: &str, edit: bool, operand: Operand) -> Result<Self> {
        let loaded = read(reader, arg)?;
        let doc = proof(&loaded, arg, edit, operand)?;
        let context = ComparisonContext::new(doc.document().value().clone());
        Ok(Self {
            doc,
            context,
            name: loaded.name,
            argument: arg.into(),
            placeholder: operand.placeholder,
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
    /// Whether `op` is checked as --check-as says: it has neither bindings
    /// nor a dependency that consumes it.
    pub fn defaulted(&self, op: &Operation) -> bool {
        op.bindings().is_empty() && !self.consumed.contains(op.key())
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
                    // Both documents have the same pointers: name the one
                    // the failure is in, when the SDK says which.
                    let document = failing(error, pair, role)
                        .map(|side| format!(" in {}", text::visible(&side.name)))
                        .unwrap_or_default();
                    let origin = error
                        .origin()
                        .map(|o| format!(" at {}{document}", text::at(&o.pointer)))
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
            format!("cannot compare the documents: {e}"),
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
    let side = failing(error, pair, role)?;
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
            validate::operand(&side.argument, side.placeholder)
        )
    };
    Some((cause, hint))
}

/// The document a comparison failure is in, when the SDK names its side.
fn failing<'a>(error: &sdk::ComparisonFailure, pair: &Pair<'a>, role: Role) -> Option<&'a Side> {
    // An explicit consumed check swaps the operands (see `explicit`).
    let swapped = role == Role::Consumed;
    Some(match error.side()? {
        sdk::ComparisonSide::Required => pair.required,
        sdk::ComparisonSide::Provided => pair.provided,
        sdk::ComparisonSide::Target if swapped => pair.provided,
        sdk::ComparisonSide::Target => pair.required,
        sdk::ComparisonSide::Candidate if swapped => pair.required,
        sdk::ComparisonSide::Candidate => pair.provided,
        _ => return None,
    })
}

fn issue(slot: &str, c: &sdk::Comparison, pair: &Pair<'_>, role: Role) -> Issue {
    let reason = c.reason().unwrap_or("the profile supplied no reason");
    let plain = || plain_reason(reason, slot, pair, role);
    if c.verdict() == Verdict::Incompatible {
        let kind = if slot == "input" {
            "input-incompatible"
        } else {
            "output-incompatible"
        };
        return Issue {
            kind,
            role: Some(role),
            detail: verbatim(reason),
            text: format!("{slot}: {}", plain()),
        };
    }
    let (detail, plain) = boundary_wording(slot, reason, pair).unwrap_or_else(|| {
        (
            match position(reason) {
                (pointer, rest) if pointer.is_empty() => format!("{slot}: {rest}"),
                (pointer, rest) => format!("{slot}, at {pointer}: {rest}"),
            },
            plain(),
        )
    });
    Issue {
        kind: c.finding().unwrap_or("unresolved"),
        role: Some(role),
        detail,
        text: format!("{slot}: {plain}"),
    }
}

/// The profile's reason in plain words, for the text output (JSON keeps it
/// verbatim, as the compat page says). "candidate" and "target" become the
/// documents they stand for, a variant counts from 1 as an alternative
/// (R7), the deciding keyword joins the sentence, and a nested position
/// follows as ", at <pointer>", so no profile code name reads as prose.
fn plain_reason(reason: &str, slot: &str, pair: &Pair<'_>, role: Role) -> String {
    // An explicit consumed check swaps the operands (see `explicit`).
    let (target, candidate) = if role == Role::Consumed {
        (pair.provided, pair.required)
    } else {
        (pair.required, pair.provided)
    };
    let names = Names {
        target: text::visible(&target.name).into_owned(),
        candidate: text::visible(&candidate.name).into_owned(),
        input: slot == "input",
    };
    let (pointer, rest) = position(reason);
    let (main, why) = match rest.split_once("; unresolved: ") {
        Some((main, why)) => (main, Some(why)),
        None => (rest, None),
    };
    let mut plain = names.sentence(main, slot);
    if let Some(why) = why {
        plain.push_str("; ");
        plain.push_str(&undecided(why));
    }
    if !pointer.is_empty() {
        plain.push_str(&format!(", at {pointer}"));
    }
    plain
}

/// The schema position a reason's path prefixes name, as a JSON Pointer
/// relative to the slot's schema, and the reason that follows them.
fn position(reason: &str) -> (String, &str) {
    let mut rest = reason;
    let mut pointer = String::new();
    loop {
        if let Some(after) = rest.strip_prefix("properties[") {
            let mut decoder = serde_json::Deserializer::from_str(after).into_iter::<String>();
            let Some(Ok(key)) = decoder.next() else {
                break;
            };
            let Some(next) = after
                .get(decoder.byte_offset()..)
                .and_then(|s| s.strip_prefix("]: "))
            else {
                break;
            };
            pointer.push_str(&format!("/properties/{}", escape(&key)));
            rest = next;
        } else if let Some(next) = rest.strip_prefix("items: ") {
            pointer.push_str("/items");
            rest = next;
        } else if let Some(next) = rest.strip_prefix("additionalProperties: ")
            && !next.starts_with("candidate ")
            && !next.starts_with("target ")
        {
            // "additionalProperties: additionalProperties: candidate forbids
            // ..." names one keyword twice, as the position and as the rule
            // that decided there: it is the object's own keyword.
            if !["candidate ", "target "]
                .iter()
                .any(|side| next.starts_with(&format!("additionalProperties: {side}")))
            {
                pointer.push_str("/additionalProperties");
            }
            rest = next;
        } else {
            break;
        }
    }
    (pointer, rest)
}

/// The profile's reason for the JSON detail: its words verbatim, with the
/// path its prefixes spell (`properties["x"]: items: `) given as the JSON
/// Pointer the text and every JSON location use, after `at`.
fn verbatim(reason: &str) -> String {
    let (pointer, rest) = position(reason);
    if pointer.is_empty() {
        rest.into()
    } else {
        format!("at {pointer}: {rest}")
    }
}

/// The two documents a comparison's reason speaks of.
struct Names {
    target: String,
    candidate: String,
    /// Values flow from target to candidate for an input, the other way
    /// for an output.
    input: bool,
}
impl Names {
    fn side(&self, word: &str) -> &str {
        if word == "target" {
            &self.target
        } else {
            &self.candidate
        }
    }
    /// One reason of the profile (its directional rules), in plain words;
    /// any other keeps its words, with the documents named.
    fn sentence(&self, main: &str, slot: &str) -> String {
        let (t, c) = (&self.target, &self.candidate);
        match main {
            "outside-profile: differing position has no profile decision rule" => {
                return "the schemas differ in a way the profile does not decide".into();
            }
            "top: inclusion in constrained receiver is unresolved" => {
                let (sender, receiver) = if self.input { (t, c) } else { (c, t) };
                return format!(
                    "the profile cannot decide whether {receiver} accepts every value {sender} allows"
                );
            }
            "additionalProperties: candidate forbids but target allows" => {
                return format!("{c} forbids additional properties, which {t} allows");
            }
            "additionalProperties: target forbids but candidate allows" => {
                return format!("{t} forbids additional properties, which {c} allows");
            }
            "candidate property not allowed by target" => {
                return format!("{c} may produce this property, which {t} does not allow");
            }
            "target property not allowed by candidate" => {
                return format!("{t} allows this property, which {c} does not");
            }
            _ => {}
        }
        if let Some(ty) = main.strip_prefix("type: candidate does not allow ") {
            return format!("{c} does not allow the type {ty}, which {t} allows");
        }
        if let Some(ty) = main
            .strip_prefix("type: candidate may produce ")
            .and_then(|s| s.strip_suffix(" which target does not allow"))
        {
            return format!("{c} may produce the type {ty}, which {t} does not allow");
        }
        if let Some((cv, tv)) = main
            .strip_prefix("const: candidate const ")
            .and_then(|s| s.split_once(" does not match target const "))
        {
            return format!("{c}'s const {cv} differs from {t}'s const {tv}");
        }
        for (a, b) in [("candidate", "target"), ("target", "candidate")] {
            let (one, other) = (self.side(a), self.side(b));
            if let Some(name) = main
                .strip_prefix(&format!("required: {a} requires "))
                .and_then(|s| s.strip_suffix(&format!(" but {b} does not")))
            {
                return format!("{one} requires {name}; {other} does not");
            }
            for key in ["const", "enum"] {
                if main == format!("{key}: {a} is unconstrained but {b} has {key}") {
                    return format!("{one} allows any value, which {other} limits with {key}");
                }
            }
            if let Some((value, constant)) = main
                .strip_prefix(&format!("const: {a} value "))
                .and_then(|s| s.split_once(&format!(" does not match {b} const ")))
            {
                return format!(
                    "{one} allows {value}, which differs from {other}'s const {constant}"
                );
            }
            if let Some(value) = main
                .strip_prefix(&format!("enum: {a} value "))
                .and_then(|s| s.strip_suffix(&format!(" not in {b} enum")))
            {
                return format!("{one} allows {value}, which {other}'s enum does not list");
            }
            if let Some(index) = main
                .strip_prefix(&format!("anyOf: {a} variant "))
                .and_then(|s| s.strip_suffix(&format!(" has no compatible {b} variant")))
                && let Some(n) = index.parse::<usize>().ok().and_then(|i| i.checked_add(1))
            {
                return format!(
                    "alternative {n} of {one}'s {slot} has no compatible alternative in {other}'s"
                );
            }
        }
        // A bound: minimum, maximum, minLength, maxItems and the like.
        if let Some((key, rest)) = main.split_once(": ") {
            if let Some(rest) = rest.strip_prefix(&format!("candidate {key} ")) {
                for order in ["greater", "less"] {
                    if let Some((cv, tv)) =
                        rest.split_once(&format!(" is {order} than target {key} "))
                    {
                        return format!("{c}'s {key} {cv} is {order} than {t}'s {tv}");
                    }
                }
            }
            if let Some(bound) = rest
                .strip_prefix(&format!("candidate has {key} "))
                .and_then(|s| s.strip_suffix(" but target is unconstrained"))
            {
                return format!("{c} has {key} {bound}; {t} has none");
            }
            if let Some(bound) =
                rest.strip_prefix(&format!("candidate missing {key} required by target "))
            {
                return format!("{c} has no {key}; {t} has {key} {bound}");
            }
        }
        self.substitute(main)
    }
    /// A reason with no plain form: the words candidate and target, outside
    /// the quoted names, become the documents they stand for.
    fn substitute(&self, reason: &str) -> String {
        let mut out = String::with_capacity(reason.len());
        let mut word = String::new();
        let (mut quoted, mut escaped) = (false, false);
        let flush = |word: &mut String, out: &mut String| {
            out.push_str(match word.as_str() {
                "candidate" => &self.candidate,
                "target" => &self.target,
                other => other,
            });
            word.clear();
        };
        for ch in reason.chars() {
            if !quoted && ch.is_ascii_alphabetic() {
                word.push(ch);
                continue;
            }
            flush(&mut word, &mut out);
            if quoted {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quoted = false;
                }
            } else if ch == '"' {
                quoted = true;
            }
            out.push(ch);
        }
        flush(&mut word, &mut out);
        out
    }
}

/// Why the profile left a comparison undecided, after the reason.
fn undecided(why: &str) -> String {
    match why {
        "pairwise coverage does not establish inclusion or a common failure" => {
            "comparing them alternative by alternative does not decide it".into()
        }
        _ => format!("the profile cannot decide it: {why}"),
    }
}

/// Expand the SDK's boundary message only when the reported position is
/// directly present and its sole outside-profile keyword is unambiguous.
fn boundary_wording(slot: &str, reason: &str, pair: &Pair<'_>) -> Option<(String, String)> {
    let (pointer, reason) = position(reason);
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
