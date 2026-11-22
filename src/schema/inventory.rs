use super::{Error, Result};
use crate::{findings::Place, json::Json};
use openbindings::{
    Document, Edit, JsonValue, Pointer, Reference, ReferenceReport, ReferenceResolution,
    SchemaOrigin, SourceLocation,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// An index of SDK observations in document order.
pub(super) struct Inventory {
    sites: Vec<Site>,
    named: HashMap<String, Vec<usize>>,
    missing: HashMap<String, Vec<usize>>,
    pub uris: Vec<String>,
}

pub(super) struct Site {
    pub reference: Reference,
    pub place: Place,
    /// The addressed resource when its fragment failed to identify a schema.
    resource: Option<SchemaOrigin>,
}

impl Site {
    /// A packaged meta-schema can already have a located target outside the OBI.
    fn external_uri(&self) -> Option<&str> {
        match &self.reference.resolution {
            ReferenceResolution::Located { target, .. } => target.retrieval_uri.as_deref(),
            ReferenceResolution::Unresolved { detail } => detail
                .resource_uri
                .as_deref()
                .or_else(|| self.resource.as_ref()?.retrieval_uri.as_deref()),
        }
    }

    pub fn pointer(&self) -> &str {
        // Readability requires OBI-01, which excludes unpaired surrogates.
        self.reference.location.pointer.as_str().unwrap_or("")
    }
}

pub(super) fn named_key(pointer: &str) -> Option<String> {
    let escaped = pointer.strip_prefix("/schemas/")?.split('/').next()?;
    Some(escaped.replace("~1", "/").replace("~0", "~"))
}

impl Inventory {
    pub fn read(doc: &Document) -> Result<Self> {
        let references = observe(doc)?;
        let mut resources = addressed_resources(doc, &references)?;
        let mut located = Vec::with_capacity(references.len());
        for reference in references {
            let at = doc
                .value()
                .locate(&reference.location.pointer)
                .ok_or_else(|| Error::trouble("cannot locate a schema reference"))?;
            located.push((at, reference));
        }
        located.sort_by_key(|(at, _)| at.byte_offset);
        let mut sites: Vec<Site> = Vec::with_capacity(located.len());
        for (at, reference) in located {
            let place = place_after(doc, &at, sites.last().map(|s| &s.place));
            let resource = resources.remove(&reference.location.pointer);
            sites.push(Site {
                reference,
                place,
                resource,
            });
        }
        let mut index = Self {
            sites,
            named: HashMap::new(),
            missing: HashMap::new(),
            uris: Vec::new(),
        };
        for (i, site) in index.sites.iter().enumerate() {
            if let Some(uri) = site.external_uri() {
                index
                    .missing
                    .entry(uri.to_owned())
                    .or_insert_with(|| {
                        index.uris.push(uri.to_owned());
                        Vec::new()
                    })
                    .push(i);
            } else if let ReferenceResolution::Located { target, .. } = &site.reference.resolution
                && let Some(key) = target.pointer.as_str().and_then(named_key)
            {
                index.named.entry(key).or_default().push(i);
            }
        }
        Ok(index)
    }

    pub fn named(&self, key: &str) -> impl Iterator<Item = &Site> {
        self.named
            .get(key)
            .into_iter()
            .flatten()
            .map(|i| &self.sites[*i])
    }
    pub fn removal_sites(&self, key: &str) -> Vec<&Site> {
        let mut sites: Vec<_> = self.named(key).chain(self.failed_into(key)).collect();
        sites.sort_by_key(|s| s.place.offset);
        sites
    }

    /// References that address the resource under `key` and whose fragment
    /// identifies nothing in it.
    pub fn failed_into(&self, key: &str) -> impl Iterator<Item = &Site> {
        self.sites.iter().filter(move |site| {
            site.resource
                .as_ref()
                .filter(|r| r.retrieval_uri.is_none())
                .and_then(|r| r.pointer.as_str())
                .and_then(named_key)
                .as_deref()
                == Some(key)
        })
    }

    pub fn has_external(&self, uri: &str) -> bool {
        self.missing.contains_key(uri)
    }
    pub fn external(&self, uri: &str) -> impl Iterator<Item = &Site> {
        self.missing
            .get(uri)
            .into_iter()
            .flatten()
            .map(|i| &self.sites[*i])
    }
}

fn observe(doc: &Document) -> Result<Vec<Reference>> {
    match doc.references() {
        ReferenceReport::Complete { references } => Ok(references),
        ReferenceReport::Incomplete { limitation, .. } => Err(Error::trouble(
            super::reference_limit(&limitation, "ob cannot inspect every schema reference")
                .unwrap_or_else(|| {
                    format!(
                        "cannot inspect every schema reference: {} ({})",
                        limitation.message, limitation.code
                    )
                }),
        )),
    }
}

/// A failed anchor/pointer lookup does not say which resource it entered.
/// Ask the SDK the separate, fragmentless URI question at those same sites in
/// an immutable draft snapshot. Only the SDK interprets bases, IDs and aliases.
/// The user's stored references and their original target results stay intact.
fn addressed_resources(
    doc: &Document,
    sites: &[Reference],
) -> Result<HashMap<Pointer, SchemaOrigin>> {
    let mut queries = Vec::new();
    let mut pointers = HashSet::new();
    for site in sites {
        let ReferenceResolution::Unresolved { detail } = &site.resolution else {
            continue;
        };
        if detail.resource_uri.is_some() {
            continue;
        }
        let Some(uri) = site
            .spelling
            .as_deref()
            .and_then(|s| fluent_uri::UriRef::parse(s).ok())
        else {
            continue;
        };
        let resource = uri.strip_fragment();
        if uri.fragment().is_none() || resource.as_str().is_empty() {
            continue;
        }
        let value =
            JsonValue::string(resource.as_str()).map_err(|e| Error::trouble(e.to_string()))?;
        pointers.insert(&site.location.pointer);
        queries.push(Edit::set_at(&site.location.pointer, value));
    }
    if queries.is_empty() {
        return Ok(HashMap::new());
    }
    let lookup = doc
        .edit(&queries)
        .map_err(|e| Error::trouble(e.to_string()))?;
    Ok(observe(&lookup)?
        .into_iter()
        .filter(|site| pointers.contains(&site.location.pointer))
        .filter_map(|site| match site.resolution {
            ReferenceResolution::Located { target, .. } => Some((site.location.pointer, target)),
            _ => None,
        })
        .collect())
}

/// References on one minified line share a prefix. Count its scalar values once.
fn place_after(doc: &Document, at: &SourceLocation, previous: Option<&Place>) -> Place {
    if let Some(prev) = previous.filter(|p| p.line == at.line) {
        let between = &doc.as_bytes()[prev.offset..at.byte_offset];
        return Place {
            line: at.line,
            offset: at.byte_offset,
            pointer: at.pointer.clone(),
            column: prev.column + String::from_utf8_lossy(between).chars().count(),
        };
    }
    Place::new(doc.as_bytes(), at)
}

pub(super) fn location(place: &Place) -> Json {
    crate::validate::location(place)
}

pub(super) fn original_location(doc: &Document, at: SourceLocation) -> Json {
    location(&Place::new(doc.as_bytes(), &at))
}

impl Inventory {
    /// External identities reachable from a set of newly embedded copies. Follow
    /// SDK targets into existing resources too. Index by source bytes so recursive
    /// references and overlapping target subtrees visit each site only once.
    pub fn dependencies(&self, doc: &Document, keys: &[String]) -> HashSet<&str> {
        if keys.is_empty() {
            return HashSet::new();
        }
        let mut unseen: BTreeSet<usize> = (0..self.sites.len()).collect();
        let mut roots: Vec<_> = keys
            .iter()
            .filter_map(|k| doc.value().get("schemas")?.get(k))
            .collect();
        let mut missing = HashSet::new();
        while let Some(schema) = roots.pop() {
            let range = super::edit::range(schema);
            let start = self.sites.partition_point(|s| s.place.offset < range.start);
            let stop = self.sites.partition_point(|s| s.place.offset < range.end);
            while let Some(i) = unseen.range(start..stop).next().copied() {
                unseen.remove(&i);
                let site = &self.sites[i];
                if let Some(uri) = site.external_uri() {
                    missing.insert(uri);
                } else if let ReferenceResolution::Located { target, .. } =
                    &site.reference.resolution
                    && let Some(value) = doc.value().at_pointer(&target.pointer)
                {
                    roots.push(value);
                }
            }
        }
        missing
    }
}
