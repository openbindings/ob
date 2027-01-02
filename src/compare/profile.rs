//! Adapt SDK slot outcomes to the report. No schema is compared by ob.
use super::*;
use crate::install::interfaces;
use ob_compat::dependency::Checked;
pub(super) use ob_compat::roles::Roles;
use openbindings::{Dependency, JsonRef, ReferenceReport, ReferenceResolution};
use openbindings_schema_comparison as sdk;
pub(super) use sdk::{
    ComparisonContext, OperationRole as Role, PROFILE_IDENTIFIER as PROFILE, PROFILE_VERSION,
    Verdict,
};
use std::{borrow::Cow, cell::OnceCell, collections::HashMap};

/// One of the two documents a comparison reads, named as its report names
/// it.
pub(crate) struct Side {
    pub(super) doc: ConformantDocument,
    pub(super) context: ComparisonContext,
    pub(super) name: String,
    pub(super) argument: String,
    /// The argument's placeholder in a copyable command (STYLE S6).
    pub(super) placeholder: &'static str,
    /// How ob names the document before it runs one of its programs, if it asks.
    pub(super) asked_about: Option<String>,
    /// Each `$ref` site the SDK locates statically in this document, and its
    /// target, read once when a cause is looked for.
    references: OnceCell<HashMap<String, String>>,
}
impl Side {
    pub(super) fn consumed_only(&self, key: &str) -> bool {
        self.doc
            .operation(key)
            .is_some_and(|op| op.bindings().is_empty())
            && self
                .doc
                .dependencies()
                .into_iter()
                .flatten()
                .any(|d| d.operation_key() == key)
    }
    /// `name` is what the words of a comparison call the document;
    /// `argument` and `placeholder`, how a copyable command names it.
    pub(crate) fn new(
        doc: ConformantDocument,
        name: String,
        argument: String,
        placeholder: &'static str,
    ) -> Self {
        Self {
            context: ComparisonContext::new(doc.document().value().clone()),
            doc,
            name,
            argument,
            placeholder,
            asked_about: None,
            references: OnceCell::new(),
        }
    }
    pub(super) fn load(
        reader: &mut obi::Reader<'_>,
        args: &ArgMatches,
        side: &'static str,
        edit: bool,
        operand: Operand,
    ) -> Result<Self> {
        let arg = arg(args, side);
        let (doc, name, origin) = if crate::native::enabled(args) {
            let (doc, origin) = crate::native::proof(args, arg, side != "obi")
                .map_err(|e| Error::Native(side, Box::new(e)))?;
            (doc, obi::name(arg).into(), origin)
        } else {
            let loaded = read(reader, arg)?;
            let doc = proof(&loaded, arg, edit, operand)?;
            (doc, loaded.name, loaded.origin)
        };
        if edit && doc.uses_native_references() {
            return Err(Error::Native(
                side,
                Box::new(crate::native::unsupported(format!(
                    "merge cannot preserve the native reference owners of {}, nothing written",
                    obi::label(arg)
                ))),
            ));
        }
        Ok(Self {
            asked_about: interfaces::asked_about(arg, origin.as_ref()),
            ..Self::new(doc, name, arg.into(), operand.placeholder)
        })
    }
    /// The pointer a `$ref` at `site` reaches in this document, when the
    /// SDK locates it statically (no dynamic scope, no other resource).
    fn reference(&self, site: &str) -> Option<&str> {
        self.references
            .get_or_init(|| {
                let ReferenceReport::Complete { references } = self
                    .doc
                    .document()
                    .references_with_limits(crate::document_limits::references())
                else {
                    return HashMap::new();
                };
                references
                    .into_iter()
                    .filter(|r| r.keyword == "$ref" && r.location.retrieval_uri.is_none())
                    .filter_map(|r| match r.resolution {
                        ReferenceResolution::Located {
                            target,
                            dynamic_lookup: false,
                        } if target.retrieval_uri.is_none() => Some((
                            r.location.pointer.as_str()?.to_owned(),
                            target.pointer.as_str()?.to_owned(),
                        )),
                        _ => None,
                    })
                    .collect()
            })
            .get(site)
            .map(String::as_str)
    }
}
/// The role `--check-as` names, for an operation with neither bindings nor
/// a dependency that consumes it.
pub(super) fn role(named: &str) -> Role {
    match named {
        "realized" => Role::Realized,
        "consumed" => Role::Consumed,
        _ => Role::Both,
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

#[derive(Clone)]
pub(super) struct Issue {
    pub kind: &'static str,
    /// On an outside-profile issue, the keyword the profile left undecided,
    /// where the detail names the one: `pattern`, `additionalProperties`.
    pub keyword: Option<String>,
    /// The slot compared, input or output; none for a missing operation.
    pub slot: Option<&'static str>,
    /// The position the profile names, as a JSON Pointer into the slot's
    /// schema ("" at its root); none when the issue names no such position.
    pub pointer: Option<String>,
    /// The issue in plain words, the documents named: the text after the
    /// slot, and the JSON detail, say the same thing.
    pub detail: String,
    pub role: Option<Role>,
    /// Where the issue is, in each document where ob can locate it.
    pub locations: Vec<Location>,
}
impl Issue {
    /// The issue's text line: its slot, then its detail.
    pub fn text(&self) -> String {
        match self.slot {
            Some(slot) => format!("{slot}: {}", self.detail),
            None => self.detail.clone(),
        }
    }
    /// The text line as printed, controls escaped: `output: new.obi.json
    /// may produce the type "string", which old.obi.json does not allow`.
    pub fn line(&self) -> String {
        text::visible(&self.text()).into_owned()
    }
    /// Whether the profile established the incompatibility, rather than
    /// leaving the comparison undecided.
    pub fn definite(&self) -> bool {
        matches!(
            self.kind,
            "missing" | "input-incompatible" | "output-incompatible"
        )
    }
}
/// A place in one of the two documents.
#[derive(Clone)]
pub(super) struct Location {
    pub document: String,
    pub pointer: String,
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}
impl Location {
    pub fn new(side: &Side, pointer: &str) -> Option<Self> {
        let document = side.doc.document();
        let at = document.value().locate(&pointer.parse().ok()?)?;
        Some(Self {
            document: side.name.clone(),
            pointer: pointer.into(),
            line: at.line,
            column: text::column(&document.as_bytes(), &at),
            offset: at.byte_offset,
        })
    }
}
/// A slot only one of the two operations states a schema for, once for the
/// pair, however many sides it is checked as.
#[derive(Clone)]
pub(super) struct NotCompared {
    pub slot: &'static str,
    /// The document whose operation states none.
    pub document: String,
    /// Whether that is the operation of `provided`, so `required`'s alone
    /// states a schema.
    pub by_provided: bool,
}
impl NotCompared {
    /// The slot's line: `output not compared: new.obi.json states no output
    /// schema`.
    pub fn line(&self) -> String {
        format!(
            "{} not compared: {} states no {} schema",
            self.slot,
            text::visible(&self.document),
            self.slot
        )
    }
}
pub(super) struct Row {
    /// The shared contract operation's key.
    pub required: String,
    /// The published name that identified `provided`: its key when that
    /// is one of the shared contract operation's names, otherwise the first
    /// of those names it carries as an alias; the key when it is missing.
    pub published: String,
    pub provided: Option<String>,
    pub identified_by_key: bool,
    /// The shared contract operation's published names, key first, that
    /// `provided` carries neither as its key nor as an alias: one carried
    /// name is the claim (spec 5.1), so these are a note, never an issue.
    pub not_carried: Vec<String>,
    /// Each slot only one of the two operations states a schema for: the
    /// profile skips it with no finding (README, "Suppression"), so it is a
    /// note, never an issue.
    pub not_compared: Vec<NotCompared>,
    pub roles: Vec<Role>,
    pub verdict: Verdict,
    pub issues: Vec<Issue>,
    /// Commands that let a comparison decide, such as ob bundle.
    pub hints: Vec<String>,
    error: bool,
}
impl Row {
    fn new(required: &str, provided: Option<&str>) -> Self {
        Self {
            required: required.into(),
            published: required.into(),
            provided: provided.map(str::to_owned),
            identified_by_key: false,
            not_carried: vec![],
            not_compared: vec![],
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
    /// The row's detail lines, as compat and merge print them: for
    /// each side the pair was checked as, whose callers its issues break,
    /// then those issues, indented under it. Checked as realized, the
    /// operation of `provided` serves the callers of `required`'s; checked
    /// as consumed, an implementation of `required`'s operation serves the
    /// callers of `provided`'s. A definite issue breaks them; an undecided
    /// one may, under a header of its own, so no header says more than the
    /// lines under it (e2e4-contracts F3); a comparison that failed decides
    /// nothing, so its header says there is no verdict for them, never that
    /// they may break (choice 77 item 10). A missing operation's line names
    /// every published name it was looked for by (choice 79).
    pub fn lines(&self, required: &Side, provided: &Side) -> Vec<String> {
        if self.provided.is_none() && required.consumed_only(&self.required) {
            let missing = self.issues.first().map(Issue::line).unwrap_or_default();
            return vec![format!(
                "{missing}. {} consumes this operation without offering a binding",
                text::visible(&required.name)
            )];
        }
        let (required, provided) = (text::visible(&required.name), text::visible(&provided.name));
        let mut lines = Vec::new();
        if self.provided.is_none() {
            let missing = self.issues.first().map(Issue::line).unwrap_or_default();
            lines.push(format!(
                "{missing}, so this breaks callers of {required} served by {provided}"
            ));
            return lines;
        }
        // Definite, then undecided, then failed: each issue under one.
        let group = |i: &Issue| match (i.definite(), i.kind) {
            (true, _) => 0,
            (false, "comparison-error") => 2,
            (false, _) => 1,
        };
        for role in [Role::Realized, Role::Consumed, Role::Both] {
            let (callers, server) = if role == Role::Consumed {
                (&provided, &required)
            } else {
                (&required, &provided)
            };
            for (kind, lead) in [
                (0, "this breaks callers of"),
                (1, "this may break callers of"),
                (2, "the comparison gives no verdict for callers of"),
            ] {
                let issues: Vec<_> = self
                    .issues
                    .iter()
                    .filter(|i| i.role == Some(role) && group(i) == kind)
                    .collect();
                if issues.is_empty() {
                    continue;
                }
                lines.push(format!(
                    "{lead} {callers} served by {server} (checked as {}):",
                    role_name(role)
                ));
                lines.extend(issues.into_iter().map(|i| format!("  {}", i.line())));
            }
        }
        lines
    }
    fn add(
        &mut self,
        slot: &'static str,
        result: &std::result::Result<sdk::Comparison, sdk::ComparisonFailure>,
        pair: &Pair<'_>,
        role: Role,
    ) {
        // What the slot decides is ob's one rule (ob_compat), which a
        // dependency's answer takes too; what follows is its words.
        let verdict = ob_compat::verdict([result]);
        let issue = match result {
            Ok(_) if verdict == Verdict::Compatible => return,
            Ok(c) => issue(slot, c, pair, role),
            Err(error) => {
                self.error = true;
                let side = failing(error, pair, role);
                let detail = if past_limit(error) {
                    self.hints
                        .push("compare fewer operations with --operation".into());
                    format!(
                        "the comparison of {} reached ob's fixed work limit of {} work units, so it gives no verdict",
                        text::visible(pair.candidate.key()),
                        crate::findings::grouped(ob_compat::MAX_WORK),
                    )
                } else if let Some((cause, hint)) = external(error, pair, role) {
                    self.hints.push(hint);
                    cause
                } else {
                    // Both documents have the same pointers: name the one
                    // the failure is in, when the SDK says which.
                    let document = side
                        .map(|side| format!(" in {}", text::visible(&side.name)))
                        .unwrap_or_default();
                    let origin = error
                        .origin()
                        .map(|o| format!(" at {}{document}", text::at(&o.pointer)))
                        .unwrap_or_default();
                    format!("{error}{origin}")
                };
                let locations = side
                    .zip(error.origin().filter(|o| o.retrieval_uri.is_none()))
                    .and_then(|(side, o)| Location::new(side, &o.pointer.to_string()))
                    .into_iter()
                    .collect();
                Issue {
                    kind: "comparison-error",
                    keyword: None,
                    slot: Some(slot),
                    pointer: None,
                    role: Some(role),
                    detail,
                    locations,
                }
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
impl Pair<'_> {
    /// Each slot exactly one operation states a schema for.
    fn unstated(&self) -> Vec<NotCompared> {
        ["input", "output"]
            .into_iter()
            .filter_map(|slot| {
                let (required, provided) = (
                    self.target.value().get(slot).is_some(),
                    self.candidate.value().get(slot).is_some(),
                );
                (required != provided).then(|| NotCompared {
                    slot,
                    document: if provided {
                        self.required
                    } else {
                        self.provided
                    }
                    .name
                    .clone(),
                    by_provided: !provided,
                })
            })
            .collect()
    }
}

/// Every operation of `required` that `keys` selects (all of them when it
/// is empty), each match checked as `roles` says.
pub(super) fn interface(
    required: &Side,
    provided: &Side,
    keys: &BTreeSet<String>,
    roles: &Roles,
) -> Result<Vec<Row>> {
    let answer = sdk::check_interface(
        &required.doc,
        &provided.doc,
        &required.context,
        &provided.context,
        &|op| keys.is_empty() || keys.contains(op.key()),
        &|_, matched| Some(roles.get(matched)),
        &limits(),
    )
    .map_err(|e| failure(&e, required, provided))?;
    Ok(rows(required, provided, &answer))
}

/// `dependency`, which `required` declares, checked against `provided` by
/// `ob_compat`, and the rows that word the SDK's records of it.
pub(super) fn dependency_interface(
    required: &Side,
    provided: &Side,
    dependency: &Dependency,
) -> Result<(Checked, Vec<Row>)> {
    let checked = ob_compat::dependency::check(dependency, &provided.doc)
        .map_err(|e| failure(&e, required, provided))?;
    let rows = rows(required, provided, checked.interface());
    Ok((checked, rows))
}

/// A comparison that compared no operation.
fn failure(e: &sdk::ComparisonFailure, required: &Side, provided: &Side) -> Error {
    if (required.doc.retains_native_chains() || provided.doc.retains_native_chains())
        && e.kind() == sdk::ComparisonFailureKind::UnsupportedCapability
    {
        let (side, doc) = if e.side() == Some(sdk::ComparisonSide::Required) {
            ("shared-contract", required)
        } else {
            ("obi", provided)
        };
        return Error::Native(
            side,
            Box::new(crate::native::unsupported(format!(
                "compat cannot compare multiple operation schema environments in {}",
                text::name(&doc.name)
            ))),
        );
    }
    interface_failure(e, &required.name, &provided.name)
}

/// The SDK's records, one row per correspondence, in the required
/// document's order.
fn rows(required: &Side, provided: &Side, answer: &sdk::InterfaceComparison) -> Vec<Row> {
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
            // Every published name the operation was looked for by, key
            // first, as the SDK tries them (choice 79).
            let target = required.doc.operation(&row.required);
            let names: Vec<Cow<'_, str>> = std::iter::once(Cow::Borrowed(row.required.as_str()))
                .chain(
                    target
                        .iter()
                        .flat_map(|t| t.aliases().into_iter().flatten()),
                )
                .collect();
            row.verdict = Verdict::Incompatible;
            row.issues.push(Issue {
                kind: "missing",
                keyword: None,
                slot: None,
                pointer: None,
                role: None,
                detail: format!(
                    "no operation of {} carries {}",
                    provided.name,
                    text::series(&names, "or")
                ),
                locations: Location::new(required, &entry("operations", &row.required))
                    .into_iter()
                    .collect(),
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
        // The target's published names, key first, as the SDK tries them.
        let names: Vec<Cow<'_, str>> = std::iter::once(Cow::Borrowed(pair.target.key()))
            .chain(pair.target.aliases().into_iter().flatten())
            .collect();
        let carried: BTreeSet<Cow<'_, str>> = std::iter::once(Cow::Borrowed(key))
            .chain(pair.candidate.aliases().into_iter().flatten())
            .collect();
        row.identified_by_key = names.iter().any(|name| *name == key);
        let matched = if row.identified_by_key {
            Some(key)
        } else {
            names
                .iter()
                .find(|name| carried.contains(*name))
                .map(|name| &**name)
        };
        if let Some(name) = matched {
            row.published = name.to_owned();
        }
        row.not_carried = names
            .iter()
            .filter(|name| !carried.contains(*name))
            .map(|name| (**name).to_owned())
            .collect();
        row.not_compared = pair.unstated();
        row.roles.push(role);
        // Input before output, as an operation states them, for every role.
        for (slot, res) in [("input", checked.input()), ("output", checked.output())] {
            if let Some(res) = res {
                row.add(slot, res, &pair, role);
            }
        }
    }
    // In the required document's order, as every list ob prints (STYLE
    // S12; the SDK's is sorted), so compat's rows and merge's plan follow
    // it; several operations of the provided document identified by one
    // operation follow that document's order.
    let order = |side: &Side| -> HashMap<String, usize> {
        crate::names::keys(side.doc.document().value().view(), "operations")
            .into_iter()
            .enumerate()
            .map(|(i, key)| (key.to_owned(), i))
            .collect()
    };
    let (theirs, ours) = (order(required), order(provided));
    rows.sort_by_key(|r| {
        (
            theirs.get(&r.required).copied(),
            r.provided.as_ref().and_then(|key| ours.get(key)).copied(),
        )
    });
    rows
}

/// What a realized check of one operation against another found, in the
/// words compat prints under a row: each definite difference, and what
/// keeps the check from deciding, each comparison the profile leaves
/// undecided or treats as an error and each slot only one operation states
/// a schema for. Delegate admission judges a delegate's operation this way
/// against the one a job accepts (ob provider add), so it words a refusal
/// as compat words the difference.
pub(crate) struct Realized {
    pub(crate) differences: Vec<String>,
    pub(crate) undecided: Vec<String>,
}

/// Check `provided`'s operation `candidate` as realizing `required`'s
/// operation `key`: whether it accepts every input and returns only outputs
/// that one allows. Both keys are the documents' own.
pub(crate) fn realized(required: &Side, key: &str, provided: &Side, candidate: &str) -> Realized {
    let target = required.doc.operation(key).expect("required key");
    let operation = provided.doc.operation(candidate).expect("provided key");
    let row = explicit(required, target, provided, operation, Role::Realized);
    let lines = |definite: bool| {
        row.issues
            .iter()
            .filter(move |i| i.definite() == definite)
            .map(Issue::line)
    };
    Realized {
        differences: lines(true).collect(),
        undecided: lines(false)
            .chain(row.not_compared.iter().map(NotCompared::line))
            .collect(),
    }
}

/// What changes for the callers of `old` once `new` serves them, in the words
/// compat prints, for each operation of `new` that one of `old` identifies and
/// that is not compatible or that it did not compare.
pub(crate) fn replaced(
    old: &Side,
    new: &Side,
) -> std::result::Result<Vec<(String, Vec<String>)>, String> {
    let roles = Roles::new(&new.doc, Role::Realized);
    let rows = interface(old, new, &BTreeSet::new(), &roles).map_err(|error| match error {
        Error::Diagnostic(_, message) => message,
        Error::Io(error) => obi::reason(&error),
        Error::Native(_, problem) => problem.message.clone(),
    })?;
    Ok((rows.into_iter())
        .filter_map(|row| {
            let mut lines = match row.verdict {
                Verdict::Compatible => vec![],
                _ => row.lines(old, new),
            };
            lines.extend(row.not_compared.iter().map(NotCompared::line));
            Some((row.provided?, lines)).filter(|(_, lines)| !lines.is_empty())
        })
        .collect())
}

/// One pair checked as `role` says, whatever its own role, as merge checks
/// a kept operation both ways before it brings bindings. Select the same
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
    row.not_compared = pair.unstated();
    for flow in [Role::Realized, Role::Consumed] {
        if role != Role::Both && flow != role {
            continue;
        }
        row.roles.push(flow);
        for (slot, direction) in [
            ("input", sdk::Direction::Input),
            ("output", sdk::Direction::Output),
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
            row.add(slot, &sdk::compare(direction, t, c, &limits()), &pair, flow);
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
    let ReferenceReport::Complete { references } = side
        .doc
        .document()
        .references_with_limits(crate::document_limits::references())
    else {
        return None;
    };
    let reference = references
        .iter()
        .find(|r| r.location.retrieval_uri.is_none() && r.location.pointer == origin.pointer)?;
    let uri = validate::external(reference)?.resource;
    let cause = format!(
        "{} references the external schema {} at {}, and ob does not fetch it",
        text::visible(&side.name),
        text::visible(&text::without_userinfo(uri)),
        text::at(&origin.pointer)
    );
    let hint = validate::embedding_command(&side.argument, side.placeholder, "it");
    Some((cause, hint))
}

/// Whether a comparison reached ob's work limit (`limits`), which says
/// nothing of the documents.
fn interface_failure(e: &sdk::ComparisonFailure, required: &str, provided: &str) -> Error {
    let message = if past_limit(e) {
        format!(
            "the comparison of {} and {} reached ob's fixed work limit of {} work units, so it gives no verdict",
            text::visible(provided),
            text::visible(required),
            crate::findings::grouped(ob_compat::MAX_WORK),
        )
    } else {
        format!(
            "cannot compare {} and {}: {e}",
            text::visible(required),
            text::visible(provided)
        )
    };
    Error::Diagnostic(
        Status::NoVerdict,
        format!("{message}\nhint: select fewer operations with --operation"),
    )
}

fn past_limit(error: &sdk::ComparisonFailure) -> bool {
    error.kind() == sdk::ComparisonFailureKind::LimitExceeded("work")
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

fn issue(slot: &'static str, c: &sdk::Comparison, pair: &Pair<'_>, role: Role) -> Issue {
    let reason = c.reason().unwrap_or("the profile supplied no reason");
    let flow = Flow::new(slot, pair, role);
    let (pointer, rest) = position(reason);
    let at = |sentence: String| located(sentence, &pointer);
    // The profile's reason in plain words, then what about the property
    // there explains it, when the documents say.
    let plain = || {
        if let Some(sentence) = every_type(rest, slot, &pointer, &flow) {
            return at(sentence);
        }
        let mut sentence = plain_reason(rest, slot, &flow);
        if let Some(cause) = undeclared(slot, &pointer, &flow) {
            sentence.push_str("; ");
            sentence.push_str(&cause);
        }
        at(sentence)
    };
    let (kind, detail, keyword) = if c.verdict() == Verdict::Incompatible {
        let kind = if slot == "input" {
            "input-incompatible"
        } else {
            "output-incompatible"
        };
        (kind, plain(), None)
    } else if c.finding() == Some("reference-cycle") {
        ("reference-cycle", plain(), None)
    } else {
        // The keyword the words name as the one left undecided, which JSON
        // carries on an outside-profile issue (choice 74).
        let (detail, keyword) = boundary_wording(slot, reason, pair)
            .map(|(detail, keyword)| (detail, Some(keyword)))
            .or_else(|| {
                let text = forbidden(slot, &pointer, &flow)?;
                Some((
                    at(format!("{text}; the profile does not decide this")),
                    Some("additionalProperties".to_owned()),
                ))
            })
            .unwrap_or_else(|| (plain(), None));
        if c.finding() == Some("outside-profile") {
            ("outside-profile", detail, keyword)
        } else {
            ("unresolved", detail, None)
        }
    };
    // The same position in each operation's slot, where each document
    // states it: the target's first, as the row names it.
    let locations = [
        (pair.required, &pair.target),
        (pair.provided, &pair.candidate),
    ]
    .into_iter()
    .filter_map(|(side, op)| {
        let (_, at) = schema_at((side, op), slot, &pointer)?;
        Location::new(side, &at)
    })
    .collect();
    Issue {
        kind,
        keyword,
        slot: Some(slot),
        pointer: Some(pointer),
        role: Some(role),
        detail,
        locations,
    }
}

/// The documents and operations a slot's values flow between: an input
/// from the target to the candidate, an output the other way. A consumed
/// check swaps the operands (see `explicit`).
struct Flow<'a> {
    target: (&'a Side, &'a Operation),
    candidate: (&'a Side, &'a Operation),
    input: bool,
}
impl<'a> Flow<'a> {
    fn new(slot: &str, pair: &'a Pair<'_>, role: Role) -> Self {
        let required = (pair.required, &pair.target);
        let provided = (pair.provided, &pair.candidate);
        let (target, candidate) = if role == Role::Consumed {
            (provided, required)
        } else {
            (required, provided)
        };
        Self {
            target,
            candidate,
            input: slot == "input",
        }
    }
    fn sender(&self) -> (&'a Side, &'a Operation) {
        if self.input {
            self.target
        } else {
            self.candidate
        }
    }
    fn receiver(&self) -> (&'a Side, &'a Operation) {
        if self.input {
            self.candidate
        } else {
            self.target
        }
    }
}

/// The profile's reason in plain words, for the text and the JSON detail
/// alike. "candidate" and "target" become the
/// documents they stand for, a variant counts from 1 as an alternative
/// (R7) and the deciding keyword joins the sentence, so no profile code
/// name reads as prose. `rest` is the reason after its position.
fn plain_reason(rest: &str, slot: &str, flow: &Flow<'_>) -> String {
    let names = Names {
        target: text::visible(&flow.target.0.name).into_owned(),
        candidate: text::visible(&flow.candidate.0.name).into_owned(),
        input: flow.input,
    };
    let (main, why) = match rest.split_once("; unresolved: ") {
        Some((main, why)) => (main, Some(why)),
        None => (rest, None),
    };
    let mut plain = names.sentence(main, slot);
    if let Some(why) = why {
        plain.push_str("; ");
        plain.push_str(&undecided(why));
    }
    plain
}

/// Keywords that add nothing to what holds below a schema: the
/// constraints on its own value (except `enum` and `const`, which can fix
/// a member), the structure the profile walks, identifiers and
/// annotations. A reference, a combinator, `patternProperties` or
/// `propertyNames` could change what holds at a position below, so ob
/// names no cause through a schema that has one.
fn literal(schema: JsonRef<'_>) -> bool {
    schema.members().is_some_and(|mut members| {
        members.all(|m| {
            m.name.as_str().is_some_and(|key| {
                matches!(
                    &*key,
                    "type"
                        | "properties"
                        | "required"
                        | "additionalProperties"
                        | "items"
                        | "minimum"
                        | "maximum"
                        | "exclusiveMinimum"
                        | "exclusiveMaximum"
                        | "multipleOf"
                        | "minLength"
                        | "maxLength"
                        | "pattern"
                        | "format"
                        | "minItems"
                        | "maxItems"
                        | "uniqueItems"
                        | "minProperties"
                        | "maxProperties"
                        | "dependentRequired"
                        | "$defs"
                        | "$id"
                        | "$anchor"
                        | "$comment"
                        | "title"
                        | "description"
                        | "examples"
                        | "default"
                        | "deprecated"
                        | "readOnly"
                        | "writeOnly"
                )
            })
        })
    })
}

/// A schema that is a reference and annotations only, so it stands for its
/// target.
fn reference_only(schema: JsonRef<'_>) -> bool {
    schema.get("$ref").is_some()
        && schema.members().is_some_and(|mut members| {
            members.all(|m| {
                m.name.as_str().is_some_and(|key| {
                    matches!(
                        &*key,
                        "$ref" | "title" | "description" | "$comment" | "examples" | "default"
                    )
                })
            })
        })
}

/// The schema an operation's slot holds at a position the profile names
/// (`/properties/<name>`, `/items`, `/additionalProperties` steps), and
/// the pointer where the document holds it. A
/// schema that is only a reference stands for the target the SDK locates
/// for it in the same document, and every schema passed on the way is
/// literal, so nothing beside it adds to what holds below.
fn schema_at<'s>(
    (side, op): (&'s Side, &Operation),
    slot: &str,
    pointer: &str,
) -> Option<(JsonRef<'s>, String)> {
    let root = side.doc.document().value();
    let mut at = format!("{}/{slot}", entry("operations", op.key()));
    let mut node = root.at(&at)?;
    let mut segments = pointer.split('/').skip(1);
    let mut hops = 0;
    loop {
        while reference_only(node) {
            hops += 1;
            if hops > 64 {
                return None;
            }
            at = side.reference(&format!("{at}/$ref"))?.to_owned();
            node = root.at(&at)?;
        }
        let Some(segment) = segments.next() else {
            return Some((node, at));
        };
        if !literal(node) {
            return None;
        }
        (node, at) = match segment {
            "properties" => {
                let key = segments.next()?;
                let name = key.replace("~1", "/").replace("~0", "~");
                (
                    node.get("properties")?.get(&name)?,
                    format!("{at}/properties/{key}"),
                )
            }
            "items" | "additionalProperties" => (node.get(segment)?, format!("{at}/{segment}")),
            _ => return None,
        };
    }
}

/// The key of the named schema an operation's slot only references, such as
/// `Token` for `{"$ref": "#/schemas/Token"}`. The slot stands for that
/// schema (see `schema_at`), so every position an issue of the slot names
/// lies inside it, where the issue's locations point.
pub(super) fn referenced(side: &Side, operation: &str, slot: &str) -> Option<String> {
    let operation = side.doc.operation(operation)?;
    let (_, at) = schema_at((side, &operation), slot, "")?;
    let key = at.strip_prefix("/schemas/")?;
    (!key.contains('/')).then(|| key.replace("~1", "/").replace("~0", "~"))
}

/// For a position naming a property (`<object>/properties/<name>`), the
/// literal object schema an operation's slot holds there (see
/// `schema_at`), and the property's name.
fn holder<'s>(
    operation: (&'s Side, &Operation),
    slot: &str,
    pointer: &str,
) -> Option<(JsonRef<'s>, String)> {
    let (object, name) = pointer.rsplit_once('/')?;
    let object = object.strip_suffix("/properties")?;
    let (node, _) = schema_at(operation, slot, object).filter(|(node, _)| literal(*node))?;
    Some((node, name.replace("~1", "/").replace("~0", "~")))
}

fn declares(object: JsonRef<'_>, name: &str) -> bool {
    object.get("properties").and_then(|p| p.get(name)).is_some()
}

/// The sending object declares the property and the receiving one rules
/// it out: it lists no such property and sets additionalProperties to
/// false. The profile leaves a schema against `false` undecided, so the
/// difference itself is what to judge (e2e2-contracts: a property added
/// under additionalProperties: false).
fn forbidden(slot: &str, pointer: &str, flow: &Flow<'_>) -> Option<String> {
    let (sender, receiver) = (flow.sender(), flow.receiver());
    let (sent, name) = holder(sender, slot, pointer)?;
    let (taken, _) = holder(receiver, slot, pointer)?;
    if !declares(sent, &name)
        || declares(taken, &name)
        || taken.get("additionalProperties")?.as_bool() != Some(false)
    {
        return None;
    }
    let required = sent
        .get("required")
        .and_then(|r| r.elements())
        .is_some_and(|mut names| names.any(|n| n.as_str().as_deref() == Some(name.as_str())));
    let verb = if required { "requires" } else { "allows" };
    Some(format!(
        "{} {verb} the property {}, which {} forbids with additionalProperties: false",
        text::visible(&sender.0.name),
        crate::json::quoted(&name),
        text::visible(&receiver.0.name)
    ))
}

/// The sending object does not declare the property and leaves
/// additionalProperties open, so any value may appear there, where the
/// receiving object declares it: the open-world reading behind an
/// incompatibility at a property one version adds (e2e2-contracts,
/// e2e2-newcomer).
fn undeclared(slot: &str, pointer: &str, flow: &Flow<'_>) -> Option<String> {
    let (sender, receiver) = (flow.sender(), flow.receiver());
    let (sent, name) = holder(sender, slot, pointer)?;
    let (taken, _) = holder(receiver, slot, pointer)?;
    let open = sent
        .get("additionalProperties")
        .is_none_or(|a| a.as_bool() == Some(true) || a.members().is_some_and(|m| m.len() == 0));
    (open && !declares(sent, &name) && declares(taken, &name)).then(|| {
        format!(
            "{} does not declare the property {}, so it allows any value there",
            text::visible(&sender.0.name),
            crate::json::quoted(&name)
        )
    })
}

/// A type failure where the sending side states no type at the position,
/// or leaves the property undeclared in an open object, so the profile
/// reads it as allowing every type: the SDK names the first type that
/// fails, one arbitrary type of all of them (e2e4-contracts F7). Say what
/// each side allows instead, in the draft's words (J8), when the receiving
/// side states its types there.
fn every_type(rest: &str, slot: &str, pointer: &str, flow: &Flow<'_>) -> Option<String> {
    if !rest.starts_with("type: candidate may produce ")
        && !rest.starts_with("type: candidate does not allow ")
    {
        return None;
    }
    let (sender, receiver) = (flow.sender(), flow.receiver());
    let (taken, _) = schema_at(receiver, slot, pointer)?;
    let types = match taken.get("type")? {
        t if t.as_str().is_some() => vec![t.as_str()?],
        t => t
            .elements()?
            .map(|e| e.as_str())
            .collect::<Option<Vec<_>>>()?,
    };
    let name = text::visible(&sender.0.name);
    let sent = if undeclared(slot, pointer, flow).is_some() {
        let (_, property) = holder(sender, slot, pointer)?;
        format!(
            "{name} does not declare the property {}, so the profile reads it as allowing every type there",
            crate::json::quoted(&property)
        )
    } else {
        let (schema, _) = schema_at(sender, slot, pointer)?;
        // The profile reads true as {}.
        let empty = schema.as_bool() == Some(true);
        if !empty && (!literal(schema) || schema.get("type").is_some()) {
            return None;
        }
        let own = if pointer.is_empty() {
            format!("{name}'s {slot} states no type of its own")
        } else {
            format!("{name} states no type of its own there")
        };
        format!("{own}, so the profile reads it as allowing every type")
    };
    let plural: Vec<&str> = types
        .iter()
        .map(|t| match &**t {
            "object" => "objects",
            "array" => "arrays",
            "string" => "strings",
            "number" => "numbers",
            "integer" => "integers",
            "boolean" => "booleans",
            other => other,
        })
        .collect();
    let allowed = match plural.split_last()? {
        (last, []) => (*last).to_owned(),
        (last, rest) => format!("{} or {last}", rest.join(", ")),
    };
    // The receiving side allows what its schema admits, in either flow, as
    // the sending side's clause says: a contract returns nothing (R12).
    Some(format!(
        "{sent}; {} allows only {}",
        text::visible(&receiver.0.name),
        text::visible(&allowed)
    ))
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

/// Whether the profile leaves a keyword undecided where the schemas differ
/// (its README, The profile boundary): one neither in its scope, nor an
/// annotation, nor an extension.
fn outside_profile(key: &str) -> bool {
    !matches!(
        key,
        // In scope.
        "$ref" | "$defs" | "allOf" | "oneOf" | "anyOf"
            | "type" | "enum" | "const"
            | "properties" | "required" | "additionalProperties" | "items"
            | "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
            | "minLength" | "maxLength" | "minItems" | "maxItems"
            // Annotations.
            | "title" | "description" | "examples" | "default" | "deprecated"
            | "readOnly" | "writeOnly" | "$comment"
            | "$schema" | "format" | "discriminator"
    ) && !key.starts_with("x-")
}

/// Expand the SDK's boundary message only when the reported position is
/// directly present and its cause is unambiguous: a sole outside-profile
/// keyword, or a `oneOf`, which stops the profile at any position where the
/// schemas differ (rule 0a; e2e4-dogfood F2). The SDK's reason names the
/// position, never the keyword, so ob reads the schemas there, and returns
/// the keyword it names with the words.
fn boundary_wording(slot: &str, reason: &str, pair: &Pair<'_>) -> Option<(String, String)> {
    let (pointer, reason) = position(reason);
    if reason != "outside-profile: differing position has no profile decision rule" {
        return None;
    }
    let mut outside = BTreeSet::new();
    let mut unions = Vec::new();
    for operation in [
        (pair.required, &pair.target),
        (pair.provided, &pair.candidate),
    ] {
        let (position, _) = schema_at(operation, slot, &pointer)?;
        // The profile reads true as {}; false has no keyword to name.
        if position.as_bool() == Some(true) {
            continue;
        }
        for m in position.members()? {
            let name = m.name.as_str()?;
            match &*name {
                // Normalization keeps a oneOf as written.
                "oneOf" => unions.push(text::visible(&operation.0.name)),
                // It may merge an allOf away, and joins a reference's target
                // with what is beside it, so either may hide the cause. A
                // reference the SDK locates stands for its target (see
                // `schema_at`).
                "$ref" | "allOf" => return None,
                key if outside_profile(key) => {
                    outside.insert(name);
                }
                _ => {}
            }
        }
    }
    let (why, keyword) = match (outside.first(), outside.len(), unions.as_slice()) {
        (Some(keyword), 1, []) => (
            format!("{} is outside the profile", text::visible(keyword)),
            &**keyword,
        ),
        (None, _, [one]) => (
            format!("{one} uses oneOf, which the profile does not decide where the schemas differ"),
            "oneOf",
        ),
        (None, _, [_, _]) => (
            "both use oneOf, which the profile does not decide where the schemas differ".into(),
            "oneOf",
        ),
        _ => return None,
    };
    Some((located(why, &pointer), keyword.to_owned()))
}

/// A difference in words, then where it was found in the slot's schema,
/// its root included: `at /` (choice 74).
fn located(sentence: String, pointer: &str) -> String {
    format!("{sentence}, at {}", text::pointer_text(pointer))
}

pub(super) fn identity(
    a: &Side,
    left: JsonRef<'_>,
    b: &Side,
    right: JsonRef<'_>,
) -> std::result::Result<bool, sdk::ComparisonFailure> {
    let l = a.context.schema(left.to_owned());
    let r = b.context.schema(right.to_owned());
    sdk::identical(Some(&l), Some(&r), &limits())
}

#[cfg(test)]
#[test]
fn failed_interface_checks_identify_both_documents_and_the_operation_selection() {
    for (kind, cause) in [
        (
            sdk::ComparisonFailureKind::LimitExceeded("work"),
            "work limit of 1,000,000,000 work units",
        ),
        (
            sdk::ComparisonFailureKind::ContextMismatch,
            "cannot compare consumer and publisher",
        ),
    ] {
        let Error::Diagnostic(Status::NoVerdict, message) =
            interface_failure(&kind.into(), "consumer", "publisher")
        else {
            panic!("expected no verdict")
        };
        assert!(
            message.contains(cause)
                && message.contains("consumer")
                && message.contains("publisher")
                && message.contains("--operation")
        );
    }
}
