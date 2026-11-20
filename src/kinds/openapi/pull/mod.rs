mod catalog;
mod compare;
use super::{
    http::Transport,
    invoke::address,
    projection::{self, Offer},
    source::{LoadError, Read},
    *,
};
use catalog::Catalog;
use compare::Comparison;
use dynamic_openapi_client::{Document, Operation};
use openbindings::{Binding, ConformantDocument};
use openbindings_kind_description::CancellationToken;
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

type Fields = BTreeMap<String, JsonValue>;
type Rows = Vec<JsonValue>;

impl<T: Transport> SourcePuller for OpenApi<T> {
    type Error = io::Error;
    type Pull<'a>
        = Job<'a, std::result::Result<PullResult, PullFailure<Self::Error>>>
    where
        T: 'a;
    fn handle_pull_source(&self, req: PullRequest, control: CancellationToken) -> Self::Pull<'_> {
        Box::pin(async move {
            let s = req
                .interface()
                .source(req.source())
                .ok_or_else(|| PullFailure::Operational(DATA.into()))?;
            let loaded = self
                .load(s.kind(), s.data(), req.context(), None, Read::Fresh)
                .await
                .map_err(|e| match e {
                    LoadError::Invalid(p) => PullFailure::Operational(p.into()),
                    LoadError::Operational(_, message) => {
                        PullFailure::Operational(io::Error::other(message))
                    }
                    LoadError::Challenge(c) => PullFailure::ContextRequired(c),
                })?;
            let completed = s
                .data()
                .filter(|data| data.get("fetch").is_some())
                .map(|_| loaded.data);
            let result = inventory(&req, &loaded.doc, completed, &control);
            if control.is_cancelled() {
                return Err(PullFailure::Cancelled);
            }
            result.map_err(|p| PullFailure::Operational(p.into()))
        })
    }
}

#[derive(Default)]
struct Report {
    operations: Fields,
    bindings: Fields,
    schemas: Fields,
    added: Rows,
    existing: Rows,
    omitted: Rows,
    bytes: usize,
}

impl Report {
    fn retain(&mut self, value: JsonValue) -> Result<JsonValue> {
        // Every retained row or addition owns an exact-JSON index. Charge both
        // encoded bytes and a minimum per entry before adding it to a map.
        self.bytes = self.bytes.saturating_add(value.bytes().len().max(256));
        if self.bytes > 8 * 1024 * 1024 {
            return Err(CARRIER);
        }
        Ok(value)
    }
    fn existing(&mut self, v: JsonValue) -> Result<()> {
        let v = self.retain(v)?;
        self.existing.push(v);
        Ok(())
    }
    fn omit(&mut self, v: JsonValue) -> Result<()> {
        let v = self.retain(v)?;
        self.omitted.push(v);
        Ok(())
    }
    fn finish(self, exhaustive: bool) -> Result<PullResult> {
        let mut additions = Fields::new();
        for (field, map) in [
            ("operations", self.operations),
            ("schemas", self.schemas),
            ("bindings", self.bindings),
        ] {
            if !map.is_empty() {
                additions.insert(field.into(), exact(&map)?);
            }
        }
        let mut report = Fields::from([
            ("added".into(), exact(&self.added)?),
            ("existing".into(), exact(&self.existing)?),
            ("omitted".into(), exact(&self.omitted)?),
            ("exhaustive".into(), exact(&exhaustive)?),
        ]);
        if !exhaustive {
            report.insert(
                "limitation".into(),
                exact(&json!({
                    "code": "example.openapi.discovery",
                    "message": "The engine could not resolve every path item."
                }))?,
            );
        }
        PullResult::from_json(object([
            ("additions", exact(&additions)?),
            ("report", exact(&report)?),
        ])?)
        .map_err(|_| CARRIER)
    }
}

const DUPLICATE: Problem = Problem(
    "example.openapi.duplicate-name",
    "More than one operation offers the same name.",
);
const AMBIGUOUS: Problem = Problem(
    "example.openapi.ambiguous-target",
    "The source cannot identify a unique changed target for the existing binding.",
);

#[derive(Default)]
struct Matches {
    at: BTreeMap<String, Vec<Binding>>,
    moved: BTreeMap<String, Vec<Binding>>,
    unassessed: BTreeSet<String>,
}
impl Matches {
    fn index(req: &PullRequest, doc: &Document, report: &mut Report) -> Result<Self> {
        let mut m = Self::default();
        for b in req
            .interface()
            .bindings()
            .into_iter()
            .flatten()
            .filter(|b| b.source_key() == req.source())
        {
            let data = b.data();
            let Ok((path, method)) = address(data.as_ref()) else {
                m.unassessed.insert(b.operation_key().into());
                report.existing(unassessed("binding", b.key(), TARGET)?)?;
                continue;
            };
            let path = path.replace("~1", "/").replace("~0", "~");
            match doc.operation(&path, method) {
                Ok(op) => m.at.entry(target(&op)).or_default().push(b),
                Err(_) if doc.discovery_complete() => {
                    m.moved.entry(b.operation_key().into()).or_default().push(b)
                }
                Err(_) => {
                    m.unassessed.insert(b.operation_key().into());
                    report.existing(unassessed("binding", b.key(), PROFILE)?)?;
                }
            }
        }
        Ok(m)
    }

    fn take(
        &mut self,
        source: &ConformantDocument,
        op: &Operation,
        key: &str,
        unique: bool,
        report: &mut Report,
    ) -> Result<Option<Vec<Binding>>> {
        if let Some(matched) = self.at.remove(&target(op)) {
            return Ok(Some(matched));
        }
        let Some(old) = source.resolve_operation(key) else {
            return Ok(Some(Vec::new()));
        };
        let mut blocked = self.unassessed.contains(old.key());
        let mut matched = Vec::new();
        if op.id().as_deref() == Some(key) {
            matched = self.moved.remove(old.key()).unwrap_or_default();
            blocked |= !matched.is_empty() && (!unique || matched.len() > 1);
        }
        if blocked {
            self.unassessed.insert(old.key().into());
            for b in matched {
                report.existing(unassessed("binding", b.key(), AMBIGUOUS)?)?;
            }
            report.omit(omitted(key, source, AMBIGUOUS)?)?;
            return Ok(None);
        }
        Ok(Some(matched))
    }
}

fn omission_status(p: Problem) -> &'static str {
    if p == projection::INVALID_SCHEMA || p == DUPLICATE {
        "invalid"
    } else {
        "implementation-unsupported"
    }
}

fn unassessed(field: &str, name: &str, p: Problem) -> Result<JsonValue> {
    exact(&json!({field:name,"status":"unassessed","reasonCode":p.0,"message":p.1}))
}
fn omitted(key: &str, original: &ConformantDocument, p: Problem) -> Result<JsonValue> {
    let mut row = json!({"item":format!("operations/{key}"),"status":omission_status(p),"reasonCode":p.0,"message":p.1});
    if let Some(existing) = original.resolve_operation(key) {
        row["existing"] = json!(format!("operations/{}", existing.key()));
    }
    exact(&row)
}
/// An added operation's description: the OpenAPI operation's `summary`,
/// then its `description` after a blank line when it says more.
fn description(op: &Operation) -> Option<String> {
    let value = op.value();
    let text = |name: &str| {
        value
            .get(name)
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.trim().is_empty())
    };
    match (text("summary"), text("description")) {
        (Some(summary), Some(more)) if more.trim() != summary.trim() => {
            Some(format!("{summary}\n\n{more}"))
        }
        (Some(summary), _) => Some(summary),
        (None, more) => more,
    }
}

fn id(op: &Operation) -> Option<String> {
    op.id().filter(|s| openbindings::is_valid_name(s))
}

/// The method and each run of ASCII letters and digits in the path, each run
/// capitalized: `GET /tasks/{id}/done` is `getTasksIdDone`. None for a path
/// with other than ASCII characters.
fn readable(op: &Operation) -> Option<String> {
    let path = op.path();
    if !path.is_ascii() {
        return None;
    }
    let mut name = op.method().as_str().to_ascii_lowercase();
    for word in path.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            name.extend(chars);
        }
    }
    Some(name)
}

/// The exact, collision-free fallback: the method and the path's UTF-8 bytes.
fn hex(op: &Operation) -> String {
    use std::fmt::Write;
    let mut name = format!("http.{}.", op.method().as_str().to_ascii_lowercase());
    for byte in op.path().bytes() {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Offered names in document order: the operation ID, or else the readable
/// name unless another operation offers it too, or else the hex fallback.
fn names(doc: &Document) -> Vec<String> {
    let mut offered: BTreeMap<String, usize> = BTreeMap::new();
    for op in doc.operations() {
        if let Some(name) = id(&op).or_else(|| readable(&op)) {
            *offered.entry(name).or_default() += 1;
        }
    }
    doc.operations()
        .map(|op| {
            id(&op).unwrap_or_else(|| {
                readable(&op)
                    .filter(|name| offered.get(name) == Some(&1))
                    .unwrap_or_else(|| hex(&op))
            })
        })
        .collect()
}

fn inventory(
    req: &PullRequest,
    doc: &Document,
    completed: Option<JsonValue>,
    control: &CancellationToken,
) -> Result<PullResult> {
    let mut report = Report::default();
    if let Some(data) = completed {
        report.existing(object([
            ("source", exact(&req.source())?),
            ("status", exact(&"stale")?),
            ("change", exact(&"dangerous")?),
            ("proposal", object([("data", data)])?),
        ])?)?;
    }
    let catalog = Catalog::read(doc, req.interface(), &mut report, control)?;
    let compare = Comparison::new(&catalog, control, &mut report)?;
    let mut matches = Matches::index(req, doc, &mut report)?;
    let names = names(doc);
    let mut counts = BTreeMap::new();
    for name in &names {
        *counts.entry(name).or_insert(0usize) += 1;
    }
    for (op, name) in doc.operations().zip(&names) {
        if control.is_cancelled() {
            return Err(CARRIER);
        }
        let unique = counts.get(name) == Some(&1);
        let Some(bound) = matches.take(req.interface(), &op, name, unique, &mut report)? else {
            continue;
        };
        let offer = if unique {
            projection::describe(&op).and_then(|d| projection::offer(&d))
        } else {
            Err(DUPLICATE)
        };
        let item = Item {
            req,
            op: &op,
            key: name,
            compare: &compare,
        };
        match offer.and_then(|offer| Ok((catalog.closure(&offer.needs)?, offer))) {
            Ok((needs, offer)) => item.reconcile(&mut report, &offer, &needs, &bound)?,
            Err(p) => {
                report.omit(omitted(name, req.interface(), p)?)?;
                for b in bound {
                    report.existing(unassessed("binding", b.key(), p)?)?;
                }
            }
        }
    }
    for b in matches.moved.into_values().flatten() {
        report.existing(exact(&json!({
            "binding": b.key(),
            "status": "unmatched",
            "reasonCode": "example.openapi.missing-target",
            "message": "The source offers no operation at this binding's target."
        }))?)?;
    }
    if let Some(webhooks) = doc.root().get("webhooks") {
        for (name, _) in webhooks
            .members()
            .ok_or(ARTIFACT)?
            .filter(|(k, _)| !k.starts_with("x-"))
        {
            report.omit(exact(&json!({
                "status": "excluded",
                "reasonCode": "example.openapi.webhooks",
                "message": "Webhooks are not callable targets.",
                "rule": "example.openapi@1 section 3",
                "details": {"webhook": name}
            }))?)?;
        }
    }
    report.finish(doc.discovery_complete())
}

struct Item<'a> {
    req: &'a PullRequest,
    op: &'a Operation,
    key: &'a str,
    compare: &'a Comparison<'a>,
}

impl Item<'_> {
    fn reconcile(
        &self,
        r: &mut Report,
        offer: &Offer,
        needs: &BTreeSet<String>,
        bound: &[Binding],
    ) -> Result<()> {
        let data = exact(&json!({"target":target(self.op)}))?;
        if !bound.is_empty() {
            for b in bound {
                r.existing(self.compare.binding(b, offer, &data)?)?;
            }
            self.compare.catalog.add_schemas(needs, r)?;
            return Ok(());
        }
        if let Some(row) = self.compare.schema_conflict(self.key, needs)? {
            return r.omit(row);
        }
        let original = self.req.interface();
        let existing = original.resolve_operation(self.key);
        if let Some(old) = &existing {
            match self.compare.slots(old, offer) {
                Ok([true, true]) => (),
                Ok(_) => {
                    return r.omit(conflict(
                        self.key,
                        &format!("operations/{}", old.key()),
                        offer.operation()?,
                    )?);
                }
                Err(p) => return r.omit(omitted(self.key, original, p)?),
            }
        }
        let binding = format!("{}.{}", self.key, self.req.source());
        if original.binding(&binding).is_some() || r.bindings.contains_key(&binding) {
            return r.omit(omitted(
                self.key,
                original,
                Problem(
                    "example.openapi.binding-name",
                    "The projected binding key is already occupied.",
                ),
            )?);
        }
        let operation = existing.as_ref().map_or(self.key, |op| op.key());
        let mut row = json!({"binding":binding,"operation":operation});
        if !offer.lossy.is_empty() {
            row["lossy"] = json!(offer.lossy);
        }
        if existing.is_some() {
            row["reused"] = json!(true);
        } else {
            let mut operation = offer.operation()?;
            if let Some(description) = description(self.op) {
                let mut fields = Fields::new();
                for m in operation.view().members().into_iter().flatten() {
                    if let Some(name) = m.name.as_str() {
                        fields.insert(name.into(), m.value.to_owned());
                    }
                }
                fields.insert("description".into(), exact(&description)?);
                operation = exact(&fields)?;
            }
            let operation = r.retain(operation)?;
            r.operations.insert(self.key.into(), operation);
        }
        let value = r.retain(object([
            ("operation", exact(&operation)?),
            ("source", exact(&self.req.source())?),
            ("data", data),
        ])?)?;
        r.bindings.insert(binding, value);
        let row = r.retain(exact(&row)?)?;
        r.added.push(row);
        self.compare.catalog.add_schemas(needs, r)
    }
}

/// An operation the source offers that the pull leaves out, because the
/// document holds `existing` (an operation or a schema it needs) with
/// another shape.
fn conflict(item: &str, existing: &str, offered: JsonValue) -> Result<JsonValue> {
    let message = if existing.starts_with("schemas/") {
        format!(
            "The operation needs {existing}, and the document's {existing} differs from the source's."
        )
    } else {
        "The source offers different input or output schemas under an existing name.".into()
    };
    object([
        ("status", exact(&"conflict")?),
        ("reasonCode", exact(&"example.openapi.conflict")?),
        ("message", exact(&message)?),
        ("item", exact(&format!("operations/{item}"))?),
        ("existing", exact(&existing)?),
        ("offered", offered),
    ])
}
