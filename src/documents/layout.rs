//! Presentation of exact SDK tokens. The flat width of each subtree is
//! computed once, bottom up. Neither pass recurses on user-controlled depth.
use super::{Result, Style};
use openbindings::{Document, JsonKind, JsonRef};
use std::borrow::Cow;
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
            Self::Root => crate::findings::fields(None),
            Self::Entry(map) => crate::findings::fields(Some(map)),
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
    key: Option<Cow<'a, str>>,
    value: JsonRef<'a>,
    role: Role,
    children: Range<usize>,
    width: usize,
}
impl<'a> Node<'a> {
    fn new(key: Option<Cow<'a, str>>, value: JsonRef<'a>, role: Role) -> Self {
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

/// The order a layout gives an object's members: ob's field order, or the
/// order the document has them, for what ob fmt changes apart from it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Ob,
    Kept,
}

fn index(root: JsonRef<'_>, role: Role, order: Order) -> Vec<Node<'_>> {
    let mut nodes = vec![Node::new(None, root, role)];
    let mut i = 0;
    while i < nodes.len() {
        let value = nodes[i].value;
        let role = nodes[i].role;
        let start = nodes.len();
        if let Some(members) = value.members() {
            let fields = role.fields();
            let mut members: Vec<_> = members.collect();
            if order == Order::Ob && !fields.is_empty() {
                members.sort_by_key(|m| {
                    let name = m.name.as_str();
                    fields
                        .iter()
                        .position(|k| Some(*k) == name.as_deref())
                        .unwrap_or(fields.len())
                });
            }
            nodes.extend(members.into_iter().map(|m| {
                Node::new(
                    Some(m.name.text()),
                    m.value,
                    role.child(m.name.as_str().as_deref().unwrap_or("")),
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
                width += child
                    .key
                    .as_deref()
                    .map_or(0, |s| s.chars().take(81).count() + 2);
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

/// Which containers a document lays out one member or element to a line
/// wherever ob's packing would put them on one line, as jq and
/// JSON.stringify(value, null, 4) do. ob fmt lays a whole document out so,
/// and an edit what it writes (write::Style), so a document in ob's packing
/// stays in it and one written by such a tool stays expanded.
#[derive(Clone, Copy, Default)]
pub(crate) struct Expanded {
    pub(crate) objects: bool,
    pub(crate) arrays: bool,
}

/// How many containers of one kind the reading judged, and how many of
/// them the document expands; `left` is how many it has not reached.
#[derive(Default)]
struct Tally {
    judged: usize,
    expanded: usize,
    left: usize,
}
impl Tally {
    /// Expanded when more than half of those judged are, so one deviation
    /// is corrected rather than adopted; none to judge is not expanded.
    fn expanded(&self) -> bool {
        2 * self.expanded > self.judged
    }
    /// Whether the containers not yet reached can no longer change the
    /// answer, however each of them is written.
    fn decided(&self) -> bool {
        2 * self.expanded > self.judged + self.left || 2 * self.expanded + self.left <= self.judged
    }
}

/// The containers `root`, whose text is `source`, expands where ob's
/// packing would not, each kind judged on its own by most of the document.
/// The containers judged are those ob's packing would put on one line: not
/// the root and its non-empty part maps, which are always expanded, and
/// each fitting in 80 columns where it stands. Such a container is expanded
/// when its first member or element starts a new line. The widths are the
/// layout's own (`index`), which neither recursion nor a container's
/// whitespace makes costly; a column is counted back at most 81 characters,
/// and the walk stops once both kinds are decided.
pub(crate) fn expanded(root: JsonRef<'_>, source: &[u8]) -> Expanded {
    let nodes = index(root, Role::Root, Order::Ob);
    let (mut objects, mut arrays) = (Tally::default(), Tally::default());
    for node in &nodes {
        match node.value.kind() {
            JsonKind::Object => objects.left += 1,
            JsonKind::Array => arrays.left += 1,
            _ => {}
        }
    }
    for node in &nodes {
        if objects.decided() && arrays.decided() {
            break;
        }
        let v = node.value;
        let (tally, first) = match v.kind() {
            JsonKind::Object => (
                &mut objects,
                v.members().and_then(|mut m| m.next()).map(|m| m.name),
            ),
            JsonKind::Array => (&mut arrays, v.element(0)),
            _ => continue,
        };
        tally.left -= 1;
        let Some(first) = first else { continue };
        if node.role.expand() || node.width > 80 {
            continue;
        }
        let at = v.location().byte_offset;
        let end = at + v.encoded_len();
        let comma = source[end..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b',');
        if column(source, at).is_none_or(|c| c + node.width + usize::from(comma) > 80) {
            continue;
        }
        tally.judged += 1;
        if source[at + 1..first.location().byte_offset].contains(&b'\n') {
            tally.expanded += 1;
        }
    }
    Expanded {
        objects: objects.expanded(),
        arrays: arrays.expanded(),
    }
}

/// The column `at` stands in, in characters from the start of its line, or
/// `None` past 80, where nothing fits; a tab counts as one, as it does
/// where the layout writes one.
fn column(source: &[u8], at: usize) -> Option<usize> {
    let mut column = 0;
    for &b in source[..at].iter().rev() {
        if b == b'\n' {
            break;
        }
        // A character counts at its first byte.
        if b & 0xc0 != 0x80 {
            column += 1;
            if column > 80 {
                return None;
            }
        }
    }
    Some(column)
}

struct Writer<'a> {
    indent: &'a str,
    line_ending: &'a str,
    output: String,
    column: usize,
    /// The column every further line starts from, past the line ending.
    base: usize,
    /// The containers laid out one member or element to a line wherever
    /// they hold any, as the document lays them out (write::Style).
    expanded: Expanded,
    /// Everything on one line, with no whitespace between the tokens, as
    /// what an edit writes into a document on one line is (write::Style).
    one_line: bool,
    max_bytes: usize,
}
impl<'a> Writer<'a> {
    fn new(indent: &'a str, line_ending: &'a str, column: usize) -> Self {
        Self {
            indent,
            line_ending,
            column,
            output: String::new(),
            base: 0,
            expanded: Expanded::default(),
            one_line: false,
            max_bytes: crate::document_limits::BYTES,
        }
    }
    /// A layout past the byte limit is a result ob declines (exit 3), as
    /// any change it cannot admit is.
    fn reserve(&self, n: usize) -> Result<()> {
        if self.output.len().saturating_add(n) > self.max_bytes {
            return Err(super::past_limit());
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

/// A whole document in `style`, its fields in ob's order, ending with a
/// line ending: one on one line is laid out anew, in the style's indent.
pub(crate) fn format(doc: &Document, style: &Style) -> Result<String> {
    whole(doc, style, Order::Ob)
}

/// [format], each object's members in the order the document has them:
/// what ob fmt does to a document's whitespace alone.
pub(crate) fn laid_out(doc: &Document, style: &Style) -> Result<String> {
    whole(doc, style, Order::Kept)
}

fn whole(doc: &Document, style: &Style, order: Order) -> Result<String> {
    let mut out = Writer::new(&style.indent, style.newline, 0);
    out.expanded = style.expanded;
    render(&mut out, doc.value().view(), Role::Root, 0, false, order)?;
    out.newline(0)?;
    Ok(out.output)
}

/// A fragment in a document's own indent unit and line ending, with its
/// objects or arrays one member or element to a line where most of the
/// document lays them out so; or on the one line of a document that has no
/// other.
pub(crate) fn fragment_in(
    value: JsonRef<'_>,
    path: &[&str],
    column: usize,
    comma: bool,
    style: &Style,
) -> Result<String> {
    fragment(
        value,
        path,
        column,
        comma,
        style,
        crate::document_limits::BYTES,
    )
}

pub(super) fn fragment(
    value: JsonRef<'_>,
    path: &[&str],
    column: usize,
    comma: bool,
    style: &Style,
    max_bytes: usize,
) -> Result<String> {
    let role = path.iter().fold(Role::Root, |role, key| role.child(key));
    let mut out = Writer::new(&style.indent, style.newline, column);
    out.expanded = style.expanded;
    out.one_line = style.one_line;
    out.max_bytes = max_bytes;
    render(&mut out, value, role, path.len(), comma, Order::Ob)?;
    Ok(out.output)
}
/// A value as ob fmt lays out a value, with its members in their order: from
/// `column`, where its first line starts, each further line after a line
/// ending and `pad` spaces, so a view can stack it under its value column.
pub(crate) fn shown(value: JsonRef<'_>, column: usize, pad: usize) -> Result<String> {
    let line_ending = format!("\n{}", " ".repeat(pad));
    let mut out = Writer::new("  ", &line_ending, column);
    out.base = column;
    render(&mut out, value, Role::Opaque, 0, false, Order::Ob)?;
    Ok(out.output)
}

/// The first root member that follows a new map in ob's field order.
pub(crate) fn next_root_field<'a>(root: JsonRef<'a>, map: &str) -> Option<JsonRef<'a>> {
    next_field(root, Role::Root, map)
}

fn next_field<'a>(object: JsonRef<'a>, role: Role, map: &str) -> Option<JsonRef<'a>> {
    let fields = role.fields();
    let rank = |name: &str| {
        fields
            .iter()
            .position(|k| *k == name)
            .unwrap_or(fields.len())
    };
    let position = rank(map);
    object
        .members()?
        .find(|m| rank(m.name.as_str().as_deref().unwrap_or("")) > position)
        .map(|m| m.name)
}

fn render(
    out: &mut Writer<'_>,
    value: JsonRef<'_>,
    role: Role,
    depth: usize,
    comma: bool,
    order: Order,
) -> Result<()> {
    let nodes = index(value, role, order);
    let mut stack = vec![Action::Value(0, depth, comma)];
    while let Some(action) = stack.pop() {
        match action {
            Action::Value(i, depth, comma) => {
                let n = &nodes[i];
                let object = n.object();
                if n.children.is_empty() {
                    match n.value.kind() {
                        JsonKind::Object => out.put("{}")?,
                        JsonKind::Array => out.put("[]")?,
                        _ => out.put(&n.value.text())?,
                    }
                    continue;
                }
                let expanded = !out.one_line
                    && (n.role.expand()
                        || out.column + n.width + usize::from(comma) > 80
                        || if object {
                            out.expanded.objects
                        } else {
                            out.expanded.arrays
                        });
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
                let key = nodes[i].key.as_deref();
                if expanded {
                    out.newline(depth)?;
                } else if !out.one_line && (!first || key.is_some()) {
                    out.put(" ")?;
                }
                if let Some(k) = key {
                    out.put(k)?;
                    out.put(if out.one_line { ":" } else { ": " })?;
                }
                stack.push(Action::Value(i, depth, !last));
            }
            Action::Close(depth, object, expanded) => {
                if expanded {
                    out.newline(depth)?;
                } else if object && !out.one_line {
                    out.put(" ")?;
                }
                out.put(if object { "}" } else { "]" })?;
            }
        }
    }
    Ok(())
}
