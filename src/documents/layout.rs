//! Presentation of exact SDK tokens. The flat width of each subtree is
//! computed once, bottom up. Neither pass recurses on user-controlled depth.
use super::{Error, Result};
use openbindings::{Document, JsonKind, JsonLimits, JsonRef};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Root,
    Map(&'static str),
    Entry(&'static str),
    Opaque,
}
impl Role {
    fn child(self, key: &str) -> Self {
        match self {
            Self::Root => match key {
                "operations" => Self::Map("operations"),
                "bindings" => Self::Map("bindings"),
                "dependencies" => Self::Map("dependencies"),
                "sources" => Self::Map("sources"),
                "schemas" => Self::Map("schemas"),
                _ => Self::Opaque,
            },
            Self::Map(ns) => Self::Entry(ns),
            Self::Entry("operations") if key == "examples" => Self::Map("examples"),
            _ => Self::Opaque,
        }
    }
    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Root => &[
                "openbindings",
                "name",
                "version",
                "description",
                "operations",
                "sources",
                "bindings",
                "dependencies",
                "schemas",
            ],
            Self::Entry("operations") => &[
                "description",
                "deprecated",
                "tags",
                "aliases",
                "input",
                "output",
                "examples",
            ],
            Self::Entry("sources") => &["kind", "data", "description"],
            Self::Entry("bindings") => &[
                "operation",
                "source",
                "data",
                "idempotent",
                "preference",
                "description",
                "deprecated",
            ],
            Self::Entry("dependencies") => &["operation", "kinds", "description"],
            Self::Entry("examples") => &["description", "input", "output"],
            _ => &[],
        }
    }
    fn expand(self) -> bool {
        matches!(
            self,
            Self::Root
                | Self::Map("operations" | "sources" | "bindings" | "dependencies" | "schemas")
        )
    }
}

struct Node<'a> {
    key: Option<&'a str>,
    value: JsonRef<'a>,
    role: Role,
    children: Range<usize>,
    width: usize,
}
impl<'a> Node<'a> {
    fn new(key: Option<&'a str>, value: JsonRef<'a>, role: Role) -> Self {
        Self {
            key,
            value,
            role,
            children: 0..0,
            width: 0,
        }
    }
    fn object(&self) -> bool {
        self.value.kind() == JsonKind::Object
    }
}

fn index(root: JsonRef<'_>, role: Role) -> Vec<Node<'_>> {
    let mut nodes = vec![Node::new(None, root, role)];
    let mut i = 0;
    while i < nodes.len() {
        let value = nodes[i].value;
        let role = nodes[i].role;
        let start = nodes.len();
        if let Some(members) = value.members() {
            let fields = role.fields();
            let mut members: Vec<_> = members.collect();
            if !fields.is_empty() {
                members.sort_by_key(|m| {
                    fields
                        .iter()
                        .position(|k| Some(*k) == m.name.as_str())
                        .unwrap_or(fields.len())
                });
            }
            nodes.extend(members.into_iter().map(|m| {
                Node::new(
                    Some(m.name.text()),
                    m.value,
                    role.child(m.name.as_str().unwrap_or("")),
                )
            }));
        } else if let Some(items) = value.elements() {
            nodes.extend(items.map(|v| Node::new(None, v, Role::Opaque)));
        }
        nodes[i].children = start..nodes.len();
        i += 1;
    }
    for i in (0..nodes.len()).rev() {
        let node = &nodes[i];
        let width = if node.children.is_empty() {
            if node.value.is_empty() == Some(true) {
                2
            } else {
                node.value.text().chars().take(81).count()
            }
        } else {
            let mut width = if node.object() { 4 } else { 2 };
            for (n, child) in nodes[node.children.clone()].iter().enumerate() {
                width += 2 * usize::from(n != 0) + child.width;
                width += child.key.map_or(0, |s| s.chars().take(81).count() + 2);
                if width > 80 {
                    break;
                }
            }
            width
        };
        nodes[i].width = width;
    }
    nodes
}

struct Writer<'a> {
    indent: &'a str,
    line_ending: &'a str,
    output: String,
    column: usize,
    /// The column every further line starts from, past the line ending.
    base: usize,
}
impl<'a> Writer<'a> {
    fn new(indent: &'a str, line_ending: &'a str, column: usize) -> Self {
        Self {
            indent,
            line_ending,
            column,
            output: String::new(),
            base: 0,
        }
    }
    fn reserve(&self, n: usize) -> Result<()> {
        if self.output.len().saturating_add(n) > JsonLimits::default().max_bytes {
            return Err(Error::usage(
                "the formatted document exceeds the SDK document byte limit",
            ));
        }
        Ok(())
    }
    fn put(&mut self, s: &str) -> Result<()> {
        self.reserve(s.len())?;
        self.output.push_str(s);
        self.column += s.chars().count();
        Ok(())
    }
    fn newline(&mut self, depth: usize) -> Result<()> {
        let width = depth.saturating_mul(self.indent.len());
        self.reserve(self.line_ending.len().saturating_add(width))?;
        self.output.push_str(self.line_ending);
        for _ in 0..depth {
            self.output.push_str(self.indent);
        }
        self.column = self.base + width;
        Ok(())
    }
}

enum Action {
    Value(usize, usize, bool),
    Member(usize, usize, bool, bool, bool),
    Close(usize, bool, bool),
}

pub(crate) fn format(doc: &Document) -> Result<String> {
    let mut out = Writer::new("  ", "\n", 0);
    render(&mut out, doc.value().view(), Role::Root, 0, false)?;
    out.newline(0)?;
    Ok(out.output)
}

/// The edited document in ob's layout, when the original was laid out as
/// ob fmt lays it out; otherwise `None`, and the edit keeps its bytes.
pub(super) fn kept(original: &Document, edited: &Document) -> Option<Document> {
    if format(original).ok()?.as_bytes() != original.as_bytes() {
        return None;
    }
    let laid_out = format(edited).ok()?;
    Document::parse_owned_with_limits(laid_out.into_bytes(), edited.limits()).ok()
}

/// A fragment in a document's own indent unit and line ending.
pub(crate) fn fragment_in(
    value: JsonRef<'_>,
    path: &[&str],
    column: usize,
    comma: bool,
    indent: &str,
    newline: &str,
) -> Result<String> {
    let role = path.iter().fold(Role::Root, |role, key| role.child(key));
    let mut out = Writer::new(indent, newline, column);
    render(&mut out, value, role, path.len(), comma)?;
    Ok(out.output)
}
/// A value as ob fmt lays out a value, with its members in their order: from
/// `column`, where its first line starts, each further line after a line
/// ending and `pad` spaces, so a view can stack it under its value column.
pub(crate) fn shown(value: JsonRef<'_>, column: usize, pad: usize) -> Result<String> {
    let line_ending = format!("\n{}", " ".repeat(pad));
    let mut out = Writer::new("  ", &line_ending, column);
    out.base = column;
    render(&mut out, value, Role::Opaque, 0, false)?;
    Ok(out.output)
}

/// The first root member that follows a new map in ob's field order.
pub(crate) fn next_root_field<'a>(root: JsonRef<'a>, map: &str) -> Option<JsonRef<'a>> {
    next_field(root, Role::Root, map)
}

/// The first member of an operation that follows a new field in ob's field
/// order, so the field goes where ob fmt puts it.
pub(crate) fn next_operation_field<'a>(operation: JsonRef<'a>, field: &str) -> Option<JsonRef<'a>> {
    next_field(operation, Role::Entry("operations"), field)
}

fn next_field<'a>(object: JsonRef<'a>, role: Role, map: &str) -> Option<JsonRef<'a>> {
    let fields = role.fields();
    let rank = |name| {
        fields
            .iter()
            .position(|k| *k == name)
            .unwrap_or(fields.len())
    };
    let position = rank(map);
    object
        .members()?
        .find(|m| rank(m.name.as_str().unwrap_or("")) > position)
        .map(|m| m.name)
}

fn render(
    out: &mut Writer<'_>,
    value: JsonRef<'_>,
    role: Role,
    depth: usize,
    comma: bool,
) -> Result<()> {
    let nodes = index(value, role);
    let mut stack = vec![Action::Value(0, depth, comma)];
    while let Some(action) = stack.pop() {
        match action {
            Action::Value(i, depth, comma) => {
                let n = &nodes[i];
                let object = n.object();
                if n.children.is_empty() {
                    out.put(match n.value.kind() {
                        JsonKind::Object => "{}",
                        JsonKind::Array => "[]",
                        _ => n.value.text(),
                    })?;
                    continue;
                }
                let expanded = n.role.expand() || out.column + n.width + usize::from(comma) > 80;
                out.put(if object { "{" } else { "[" })?;
                stack.push(Action::Close(depth, object, expanded));
                for j in n.children.clone().rev() {
                    let first = j == n.children.start;
                    let last = j + 1 == n.children.end;
                    stack.push(Action::Member(j, depth + 1, first, last, expanded));
                }
            }
            Action::Member(i, depth, first, last, expanded) => {
                if !first {
                    out.put(",")?;
                }
                let key = nodes[i].key;
                if expanded {
                    out.newline(depth)?;
                } else if !first || key.is_some() {
                    out.put(" ")?;
                }
                if let Some(k) = key {
                    out.put(k)?;
                    out.put(": ")?;
                }
                stack.push(Action::Value(i, depth, !last));
            }
            Action::Close(depth, object, expanded) => {
                if expanded {
                    out.newline(depth)?;
                } else if object {
                    out.put(" ")?;
                }
                out.put(if object { "}" } else { "]" })?;
            }
        }
    }
    Ok(())
}
