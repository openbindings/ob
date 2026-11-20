use super::*;
use openbindings::{Operation as ObOperation, Schema};
use openbindings_schema_comparison::{
    ComparisonContext, ComparisonLimits, Direction, SchemaInput, Verdict, compare_with_control,
    identical_with_references_and_control,
};

const UNKNOWN: Problem = Problem(
    "example.openapi.comparison",
    "The comparison of the source and document schemas did not establish identity.",
);

pub(super) struct Comparison<'a> {
    pub catalog: &'a Catalog,
    context: ComparisonContext,
    control: &'a CancellationToken,
    // A differing existing component conflicts with any new binding that
    // needs it. A failed comparison provides no basis for a conflict.
    schemas: BTreeMap<String, Result<bool>>,
}

impl<'a> Comparison<'a> {
    pub fn new(
        catalog: &'a Catalog,
        control: &'a CancellationToken,
        report: &mut Report,
    ) -> Result<Self> {
        let root = object([
            ("openbindings", exact(&"0.2.0")?),
            ("operations", exact(&json!({}))?),
            ("schemas", exact(&catalog.schemas)?),
        ])?;
        let mut c = Self {
            catalog,
            context: ComparisonContext::new(root),
            control,
            schemas: BTreeMap::new(),
        };
        for (key, existing) in &catalog.original {
            if let Some(proposed) = catalog.schemas.get(key) {
                let needs = catalog.closure(catalog.needs.get(key).ok_or(PROFILE)?);
                let outcome = needs
                    .as_ref()
                    .map_err(|p| *p)
                    .and_then(|_| c.identity(Some(existing), Some(proposed), false));
                let row = match outcome {
                    Ok(true) => exact(&json!({"schema":key,"status":"current"}))?,
                    Ok(false) => {
                        if let Ok(needs) = &needs {
                            catalog.add_schemas(needs, report)?;
                        }
                        object([
                            ("schema", exact(&key)?),
                            ("status", exact(&"stale")?),
                            ("change", exact(&"dangerous")?),
                            ("proposal", object([("schema", proposed.clone())])?),
                        ])?
                    }
                    Err(p) => unassessed("schema", key, p)?,
                };
                report.existing(row)?;
                c.schemas.insert(key.clone(), outcome);
            }
        }
        Ok(c)
    }

    fn identity(
        &self,
        old: Option<&Schema>,
        new: Option<&JsonValue>,
        all_leaves: bool,
    ) -> Result<bool> {
        let old = old.map(SchemaInput::from);
        let new = new.map(|s| self.context.schema(s.clone()));
        identical_with_references_and_control(
            old.as_ref(),
            new.as_ref(),
            &|r| {
                all_leaves
                    || r.base().is_none()
                        && r.spelling()
                            .strip_prefix("#/schemas/")
                            .is_some_and(|name| self.catalog.schemas.contains_key(name))
            },
            &ComparisonLimits::default(),
            self.control,
        )
        .map_err(|_| UNKNOWN)
    }

    pub fn slots(&self, old: &ObOperation, offer: &Offer) -> Result<[bool; 2]> {
        Ok([
            self.identity(old.input().as_ref(), Some(&offer.input), false)?,
            self.identity(old.output().as_ref(), offer.output.as_ref(), false)?,
        ])
    }

    pub fn schema_conflict(
        &self,
        key: &str,
        needs: &BTreeSet<String>,
    ) -> Result<Option<JsonValue>> {
        for name in needs {
            match self.schemas.get(name) {
                Some(Ok(false)) => {
                    let offered = self.catalog.schemas.get(name).ok_or(PROFILE)?.clone();
                    return conflict(key, &format!("schemas/{name}"), offered).map(Some);
                }
                Some(Err(p)) => {
                    let message = if *p == UNKNOWN {
                        format!(
                            "The operation needs schemas/{name}, and the comparison could not decide whether the document's schemas/{name} equals the source's."
                        )
                    } else {
                        p.1.to_owned()
                    };
                    return exact(&json!({
                        "item": format!("operations/{key}"),
                        "status": "implementation-unsupported",
                        "reasonCode": p.0,
                        "message": message
                    }))
                    .map(Some);
                }
                _ => (),
            }
        }
        Ok(None)
    }

    pub fn binding(&self, b: &Binding, offer: &Offer, data: &JsonValue) -> Result<JsonValue> {
        let old = b.operation();
        let mut proposal = Fields::new();
        let mut worst = Verdict::Compatible;
        if b.data().is_none_or(|v| v.semantic_eq(data) != Some(true)) {
            proposal.insert("data".into(), data.clone());
        }
        for (name, direction, old, new) in [
            ("input", Direction::Input, old.input(), Some(&offer.input)),
            (
                "output",
                Direction::Output,
                old.output(),
                offer.output.as_ref(),
            ),
        ] {
            match self.identity(old.as_ref(), new, false) {
                Ok(true) => continue,
                Ok(false) if self.identity(old.as_ref(), new, true) == Ok(true) => {
                    return unassessed("binding", b.key(), UNKNOWN);
                }
                Err(p) => return unassessed("binding", b.key(), p),
                _ => (),
            }
            if let Some(v) = new {
                proposal.insert(name.into(), v.clone());
            } else {
                proposal.insert("remove".into(), exact(&[name])?);
            }
            let verdict = match (old.as_ref(), new) {
                (Some(old), Some(new)) => compare_with_control(
                    direction,
                    &SchemaInput::from(old),
                    &self.context.schema(new.clone()),
                    &ComparisonLimits::default(),
                    self.control,
                )
                .map_or(Verdict::Indeterminate, |c| c.verdict()),
                _ => Verdict::Incompatible,
            };
            worst = worst.max(verdict);
        }
        if proposal.is_empty() {
            return exact(&json!({"binding":b.key(),"status":"current"}));
        }
        let change = match worst {
            Verdict::Compatible => "non-breaking",
            Verdict::Indeterminate => "dangerous",
            Verdict::Incompatible => "breaking",
        };
        object([
            ("binding", exact(&b.key())?),
            ("status", exact(&"stale")?),
            ("change", exact(&change)?),
            ("proposal", exact(&proposal)?),
        ])
    }
}
