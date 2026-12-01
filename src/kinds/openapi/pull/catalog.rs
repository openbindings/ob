use super::*;

pub(super) struct Catalog {
    pub schemas: Fields,
    pub original: BTreeMap<String, openbindings::Schema>,
    pub(super) needs: BTreeMap<String, BTreeSet<String>>,
}
impl Catalog {
    pub fn read(
        doc: &Document,
        original: &ConformantDocument,
        report: &mut Report,
        control: &CancellationToken,
    ) -> Result<Self> {
        let mut cat = Self {
            schemas: Fields::new(),
            needs: BTreeMap::new(),
            original: original.schemas().unwrap_or_default().into_iter().collect(),
        };
        if let Some(schemas) = doc.root().get("components").and_then(|c| c.get("schemas")) {
            for (key, schema) in schemas.members().ok_or(ARTIFACT)? {
                if control.is_cancelled() {
                    return Err(CARRIER);
                }
                let mut needs = BTreeSet::new();
                let projected = if !projection::component_name(key) {
                    Err(PROFILE)
                } else {
                    doc.entry_resource()
                        .schema_at(&format!("/components/schemas/{key}"))
                        .ok()
                        .filter(|s| s.keywords_supported())
                        .ok_or(PROFILE)
                        .and_then(|_| projection::relocate(&schema, &mut needs))
                        .and_then(|value| {
                            projection::validate_slots(
                                object([("input", value.clone())])?,
                                &needs,
                            )?;
                            Ok(value)
                        })
                };
                match projected {
                    Ok(value) => {
                        cat.schemas.insert(key.into(), value);
                        cat.needs.insert(key.into(), needs);
                    }
                    Err(p) => {
                        if cat.original.contains_key(key) {
                            report.existing(unassessed("schema", key, p)?)?;
                        }
                        let mut row =
                            json!({"status":omission_status(p),"reasonCode":p.0,"message":p.1});
                        if openbindings::is_valid_name(key) {
                            row["item"] = json!(format!("schemas/{key}"));
                        }
                        report.omit(exact(&row)?)?;
                    }
                }
            }
        }
        Ok(cat)
    }

    // A set of visited names terminates recursive component references.
    pub fn closure(&self, direct: &BTreeSet<String>) -> Result<BTreeSet<String>> {
        let mut reached = BTreeSet::new();
        let mut frontier = direct.clone();
        while let Some(key) = frontier.pop_first() {
            for dep in self.needs.get(&key).ok_or(PROFILE)? {
                if !reached.contains(dep) && dep != &key {
                    frontier.insert(dep.clone());
                }
            }
            reached.insert(key);
        }
        Ok(reached)
    }
    pub fn add_schemas(&self, needs: &BTreeSet<String>, r: &mut Report) -> Result<()> {
        for key in needs {
            if !self.original.contains_key(key) && !r.schemas.contains_key(key) {
                let schema = r.retain(self.schemas.get(key).ok_or(PROFILE)?.clone())?;
                r.schemas.insert(key.clone(), schema);
            }
        }
        Ok(())
    }
}
