//! Snapshot explicitly supplied references at ingestion. The result is an
//! ordinary single OpenAPI document. A pull, check or invocation needs no
//! host state and never reopens the files.
use super::*;
use crate::document_limits;
use dynamic_openapi_client::{graph::ResourceLayout, schema::SchemaProfile, uri};
use openbindings::{Document, Edit};
use openbindings_openapi::Options;
use std::collections::VecDeque;

#[derive(Clone, PartialEq, Eq)]
enum Site {
    Schema(SchemaProfile),
    Object(ReferenceKind),
}

impl Site {
    fn at(resource: &ResourceHandle, pointer: &str) -> Option<Self> {
        if let Ok(schema) = resource.schema_at(pointer) {
            return Some(Self::Schema(schema.profile().clone()));
        }
        use ReferenceKind::*;
        [
            PathItem,
            Response,
            Parameter,
            RequestBody,
            Header,
            SecurityScheme,
            Example,
            Link,
            Callback,
            MediaType,
        ]
        .into_iter()
        .find(|kind| resource.protocol_at(pointer, *kind).is_ok())
        .map(Self::Object)
    }

    fn group(&self, edition: Edition) -> Result<&'static str> {
        use ReferenceKind::*;
        Ok(match self {
            Self::Schema(_) => "schemas",
            Self::Object(PathItem) if edition == Edition::OpenApi30 => "x-ob-pathItems",
            Self::Object(PathItem) => "pathItems",
            Self::Object(Response) => "responses",
            Self::Object(Parameter) => "parameters",
            Self::Object(RequestBody) => "requestBodies",
            Self::Object(Header) => "headers",
            Self::Object(MediaType) => "mediaTypes",
            _ => return Err(unsupported("this kind of Reference Object")),
        })
    }
}

fn unsupported(what: &str) -> Error {
    Error::refuse(format!(
        "ob cannot safely bundle {what} with --resource; nothing was written"
    ))
    .hint("supply a reviewed single-file description instead")
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::usage(format!(
        "cannot bundle the OpenAPI description: {}",
        text::visible(&error.to_string())
    ))
}

/// Only a Path Item or an operation can introduce a server list in a
/// selected fragment. A property called servers, or an example, is data.
fn server_scope(resource: &ResourceHandle, pointer: &str) -> bool {
    let path_item = |at: &str| resource.protocol_at(at, ReferenceKind::PathItem).is_ok();
    if path_item(pointer) {
        return true;
    }
    let Some((parent, field)) = pointer.rsplit_once('/') else {
        return false;
    };
    // A Path Item extension and the additionalOperations map are not
    // operations. Inside that map, even "x-note" can name a method.
    (path_item(parent) && Method::parse(field).is_some())
        || parent
            .strip_suffix("/additionalOperations")
            .is_some_and(path_item)
}

struct Part {
    base: String,
    destination: String,
    value: Value,
    site: Site,
}

struct Bundle<'a> {
    entry: &'a str,
    edition: Edition,
    options: &'a Options,
    files: HashMap<String, Value>,
    // Reserve destinations before visiting children, including recursive schemas.
    destinations: HashMap<String, (Site, String)>,
    used: BTreeSet<String>,
    pending: VecDeque<Part>,
    remaining: usize,
}

pub(super) fn bundle(
    root: OpenApi,
    input: &DescriptionInput<'_>,
    options: &Options,
) -> Result<OpenApi> {
    // Swagger 2.0 has no components to bundle into, and a referenced
    // operation's own schemes could move a call's destination.
    if swagger(&root) {
        return Err(unsupported("a Swagger 2.0 description"));
    }
    let entry = input
        .location
        .ok_or_else(|| Error::usage("--resource needs --location"))?;
    let mut builder =
        DocumentBuilder::new(options.description_limits(), options.graph_limits.clone());
    let id = builder
        .add(ResourceInput::at(entry, input.bytes).map_err(invalid)?)
        .map_err(invalid)?;
    let mut files = HashMap::new();
    for (name, bytes) in input.resources {
        let uri = uri::resolve(name, entry).map_err(invalid)?;
        Reader
            .check_location(&uri)
            .map_err(|_| Error::usage("--resource needs a URI without credentials or fragment"))?;
        if uri == entry || files.contains_key(&uri) {
            return Err(Error::usage(
                "each --resource must name a distinct URI different from --location",
            ));
        }
        openbindings_openapi::check_description_yaml(bytes, &options.description_limits())
            .map_err(invalid)?;
        let resource = builder
            .add(ResourceInput::at(&uri, bytes.as_slice()).map_err(invalid)?)
            .map_err(invalid)?;
        files.insert(uri, resource);
    }
    // Admit all original bytes under the client's aggregate graph budgets.
    let graph = builder.build(id).map_err(invalid)?;
    if graph.resources().len() != files.len() + 1 {
        return Err(Error::usage("duplicate --resource identities"));
    }
    // A fragment may inherit a different base from an ancestor which is
    // outside the selected subtree. Check before extracting any subtree.
    let mut used = BTreeSet::new();
    // Even an unreferenced component belongs to the author.
    if let Some(components) = root.root().get("components")
        && let Some(groups) = components.members()
    {
        for (_, group) in groups {
            if let Some(items) = group.members() {
                used.extend(items.map(|(_, item)| item.location().pointer));
            }
        }
    }
    for resource in graph.resources() {
        let mut stack = vec![resource.root()];
        while let Some(value) = stack.pop() {
            if let Some(members) = value.members() {
                // Do not accidentally satisfy a dangling local pointer by
                // giving an imported component its name. Reserve back-edges
                // from other files before allocating any destinations.
                if let Some(reference) = value.get("$ref")
                    && let Some(raw) = reference.as_str()
                    && let Some(base) = resource.retrieval_uri()
                    && let Ok(resolved) = uri::resolve(raw, base)
                    && let Some((address, fragment)) = resolved.split_once('#')
                    && address == entry
                    && let Ok(pointer) =
                        percent_encoding::percent_decode_str(fragment).decode_utf8()
                    && pointer.starts_with("/components/")
                {
                    used.insert(pointer.split('/').take(4).collect::<Vec<_>>().join("/"));
                }
                if [
                    "$id",
                    "$self",
                    "$schema",
                    "$anchor",
                    "$dynamicAnchor",
                    "$dynamicRef",
                    "jsonSchemaDialect",
                ]
                .iter()
                .any(|k| value.get(k).is_some())
                {
                    return Err(unsupported(
                        "a resource with its own identifier, dialect or dynamic scope",
                    ));
                }
                stack.extend(members.map(|(_, child)| child));
            } else if let Some(items) = value.elements() {
                stack.extend(items);
            }
        }
    }
    let mut bundle = Bundle {
        entry,
        edition: root.edition().map_err(invalid)?,
        options,
        files: files
            .into_iter()
            .map(|(uri, id)| (uri, graph.resource(id).expect("admitted resource").root()))
            .collect(),
        destinations: HashMap::new(),
        used,
        pending: VecDeque::new(),
        remaining: document_limits::BYTES,
    };
    let mut document = bundle.rewrite(&root, entry)?;
    let mut additions = Vec::new();
    let mut groups = BTreeSet::new();
    while let Some(part) = bundle.pending.pop_front() {
        let group = part.site.group(bundle.edition)?;
        groups.insert(group);
        if document.value().at(&part.destination).is_some() {
            return Err(unsupported("a component name already used in the entry"));
        }
        let typed = bundle.index(&part)?;
        let value = bundle.rewrite(&typed, &part.base)?;
        additions.push(Edit::set_at(&part.destination, value.value().clone()));
    }
    if additions.is_empty() {
        return Ok(root);
    }
    let empty = document_limits::value("{}").map_err(invalid)?;
    if document.value().get("components").is_none() {
        document = document
            .edit(&[Edit::set(&["components"], empty.clone())])
            .map_err(invalid)?;
    }
    let maps: Vec<_> = groups
        .into_iter()
        .filter(|name| {
            document
                .value()
                .at(&format!("/components/{name}"))
                .is_none()
        })
        .map(|name| Edit::set(&["components", name], empty.clone()))
        .collect();
    document = document
        .edit(&maps)
        .map_err(invalid)?
        .edit(&additions)
        .map_err(invalid)?;
    parse(&document.as_bytes(), Some(entry), options).map_err(invalid)
}

impl Bundle<'_> {
    // A standalone fragment gets its type from the referring position. This
    // lets the client's index distinguish real references from example data.
    fn index(&self, part: &Part) -> Result<OpenApi> {
        let layout = match &part.site {
            Site::Schema(profile) => ResourceLayout::new().schema("", profile.clone()),
            Site::Object(kind) => ResourceLayout::new().protocol("", *kind, self.edition),
        };
        let mut builder = DocumentBuilder::new(
            self.options.description_limits(),
            self.options.graph_limits.clone(),
        );
        let input = ResourceInput::at(&part.base, part.value.raw().as_bytes())
            .map_err(invalid)?
            .layout(layout);
        let id = builder.add(input).map_err(invalid)?;
        builder.build(id).map_err(invalid)
    }

    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(|| unsupported("a bundle over the document byte limit"))?;
        Ok(())
    }

    fn rewrite(&mut self, doc: &OpenApi, base: &str) -> Result<Document> {
        let resource = doc.entry_resource();
        let mut stack = vec![doc.root()];
        let mut edits = Vec::new();
        while let Some(value) = stack.pop() {
            if let Some(members) = value.members() {
                // Moving a server into an embedded document would give it
                // entry-server authority (OA31-095). Never make that upgrade.
                if base != self.entry
                    && value.get("servers").is_some()
                    && server_scope(&resource, &value.location().pointer)
                {
                    return Err(unsupported("a server declaration in a referenced file").hint(
                        "check the destination first. Moving a server into the entry can change where calls go without asking for a base URL",
                    ));
                }
                if let Some(reference) = value.get("$ref")
                    && let Some(raw) = reference.as_str()
                    && let Some(site) = Site::at(&resource, &value.location().pointer)
                    && let Some(replacement) = self.target(base, raw, site)?
                {
                    self.charge(replacement.len())?;
                    edits.push(Edit::set_at(
                        &reference.location().pointer,
                        JsonValue::string(&replacement).map_err(invalid)?,
                    ));
                }
                stack.extend(members.map(|(_, v)| v));
            } else if let Some(items) = value.elements() {
                stack.extend(items);
            }
        }
        document_limits::document(doc.root().raw())
            .map_err(invalid)?
            .edit(&edits)
            .map_err(invalid)
    }

    fn target(&mut self, base: &str, raw: &str, site: Site) -> Result<Option<String>> {
        let absolute = uri::resolve(raw, base).map_err(invalid)?;
        let (uri, fragment) = absolute.split_once('#').unwrap_or((&absolute, ""));
        if uri == self.entry {
            return Ok((base != self.entry).then(|| format!("#{fragment}")));
        }
        // An unsupplied nested reference must keep its original base. Leave
        // it unresolved for the kind to report against the affected operation.
        let Some(file) = self.files.get(uri) else {
            return Ok((base != self.entry).then_some(absolute));
        };
        let pointer = percent_encoding::percent_decode_str(fragment)
            .decode_utf8()
            .map_err(invalid)?;
        if !pointer.is_empty() && !pointer.starts_with('/') {
            return Err(unsupported("a non-pointer fragment"));
        }
        let key = format!("{uri}#{pointer}");
        if let Some((prior, destination)) = self.destinations.get(&key) {
            if prior != &site {
                return Err(unsupported("one target used as different object kinds"));
            }
            return Ok(Some(format!("#{destination}")));
        }
        let Ok(value) = file.pointer(&pointer) else {
            return Ok(Some(absolute));
        };
        let group = site.group(self.edition)?;
        let name = if pointer.is_empty() {
            let file = uri
                .split('?')
                .next()
                .unwrap_or(uri)
                .rsplit('/')
                .next()
                .unwrap_or_default();
            file.rsplit_once('.').map_or(file, |(stem, _)| stem)
        } else {
            pointer.rsplit('/').next().unwrap_or_default()
        };
        let name: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
            .take(80)
            .collect();
        let name = if name.is_empty() { "item" } else { &name };
        let mut destination = format!("/components/{group}/{name}");
        if !self.used.insert(destination.clone()) {
            use sha2::{Digest, Sha256};
            destination.push_str(&format!("_{:x}", Sha256::digest(&key))[..13]);
            if !self.used.insert(destination.clone()) {
                return Err(unsupported("ambiguous component names"));
            }
        }
        if self.destinations.len() >= self.options.graph_limits.layout_roots {
            return Err(unsupported("too many referenced objects"));
        }
        self.charge(
            value
                .raw()
                .len()
                .saturating_add(key.len())
                .saturating_add(uri.len()),
        )?;
        self.destinations
            .insert(key, (site.clone(), destination.clone()));
        self.pending.push_back(Part {
            base: uri.into(),
            destination: destination.clone(),
            value,
            site,
        });
        Ok(Some(format!("#{destination}")))
    }
}
