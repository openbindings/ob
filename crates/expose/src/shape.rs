//! What a schema declares about the values at one place, as far as a command line can use it.
//!
//! This is no evaluation. It reads what `type`, `enum`, `const`, `properties`, `required`,
//! `items`, `$ref`, `allOf`, `anyOf` and `oneOf` declare. Whatever else a schema says can only
//! narrow the values further, so a type that is missing here is never one the schema admits.
use openbindings::{JsonKind, JsonRef, JsonValue, SchemaEnvironment, SchemaNode, SchemaOrigin};

/// Schemas, member names and listed values looked at for one place, and how far a schema may
/// lie from it through references and branches. A place that needs more is read as if its
/// schema said nothing, so its value is JSON.
const WORK: usize = 5_000;
const DISTANCE: usize = 64;

/// A set of JSON types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Types(u8);
impl Types {
    pub const NULL: Self = Self(1);
    pub const BOOLEAN: Self = Self(2);
    pub const NUMBER: Self = Self(4);
    pub const STRING: Self = Self(8);
    pub const ARRAY: Self = Self(16);
    pub const OBJECT: Self = Self(32);
    pub const ALL: Self = Self(63);
    const NONE: Self = Self(0);

    fn named(name: &str) -> Self {
        match name {
            "null" => Self::NULL,
            "boolean" => Self::BOOLEAN,
            "number" | "integer" => Self::NUMBER,
            "string" => Self::STRING,
            "array" => Self::ARRAY,
            "object" => Self::OBJECT,
            _ => Self::NONE,
        }
    }
    fn of(value: JsonRef<'_>) -> Self {
        match value.kind() {
            JsonKind::Null => Self::NULL,
            JsonKind::Boolean => Self::BOOLEAN,
            JsonKind::Number => Self::NUMBER,
            JsonKind::String => Self::STRING,
            JsonKind::Array => Self::ARRAY,
            JsonKind::Object => Self::OBJECT,
        }
    }
    pub fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
    pub fn kinds(self) -> Vec<JsonKind> {
        [
            (Self::NULL, JsonKind::Null),
            (Self::BOOLEAN, JsonKind::Boolean),
            (Self::NUMBER, JsonKind::Number),
            (Self::STRING, JsonKind::String),
            (Self::ARRAY, JsonKind::Array),
            (Self::OBJECT, JsonKind::Object),
        ]
        .into_iter()
        .filter(|(types, _)| self.has(*types))
        .map(|(_, kind)| kind)
        .collect()
    }
    /// Whether these are the types, apart from null.
    pub fn only(self, other: Self) -> bool {
        self.0 & !Self::NULL.0 == other.0
    }
}

/// The schemas that together apply to one place.
#[derive(Clone)]
pub(crate) enum Node {
    One(SchemaNode),
    All(Vec<Node>),
    Any(Vec<Node>),
}
impl Node {
    /// Both apply. This keeps the tree flat, however many there are.
    fn all(self, other: Self) -> Self {
        match self {
            Self::All(mut all) => {
                all.push(other);
                Self::All(all)
            }
            one => Self::All(vec![one, other]),
        }
    }
    /// Either may apply.
    fn any(self, other: Self) -> Self {
        match self {
            Self::Any(mut any) => {
                any.push(other);
                Self::Any(any)
            }
            one => Self::Any(vec![one, other]),
        }
    }
}
/// Add members, putting the schemas of one name together.
fn merge(own: &mut Vec<(String, Node)>, other: Vec<(String, Node)>, join: fn(Node, Node) -> Node) {
    for (name, node) in other {
        match own.iter().position(|(n, _)| *n == name) {
            Some(at) => {
                let joined = join(own[at].1.clone(), node);
                own[at].1 = joined;
            }
            None => own.push((name, node)),
        }
    }
}

/// What the schemas at one place declare.
#[derive(Clone)]
pub(crate) struct Shape {
    pub types: Types,
    /// The declared members of an object, in the order the document gives them.
    pub members: Vec<(String, Node)>,
    pub required: Vec<String>,
    /// The schema of every item of an array.
    pub items: Option<Node>,
    /// Whether items differ by their position.
    pub tuple: bool,
    /// Every value, where the schema lists them.
    pub choices: Option<Vec<JsonValue>>,
    /// The only texts that a value can be, where they are listed.
    pub texts: Option<Vec<String>>,
    /// Whether the schema is beyond a limit, so nothing of it is told.
    pub beyond: bool,
    pub description: Option<String>,
    pub format: Option<String>,
    pub default: Option<JsonValue>,
    pub deprecated: bool,
}
impl Shape {
    pub fn unknown() -> Self {
        Self {
            types: Types::ALL,
            members: vec![],
            required: vec![],
            items: None,
            tuple: false,
            choices: None,
            texts: None,
            beyond: false,
            description: None,
            format: None,
            default: None,
            deprecated: false,
        }
    }
    /// What holds where both apply. Text about `self` goes before text about `other`.
    fn and(mut self, other: Self) -> Self {
        self.types = self.types.and(other.types);
        merge(&mut self.members, other.members, Node::all);
        for name in other.required {
            if !self.required.contains(&name) {
                self.required.push(name);
            }
        }
        self.items = match (self.items, other.items) {
            (Some(a), Some(b)) => Some(Node::all(a, b)),
            (a, b) => a.or(b),
        };
        self.tuple |= other.tuple;
        self.choices = match (self.choices, other.choices) {
            (Some(a), Some(b)) => Some(a.into_iter().filter(|v| holds(&b, v)).collect()),
            (a, b) => a.or(b),
        };
        self.texts = match (self.texts, other.texts) {
            (Some(a), Some(b)) => Some(a.into_iter().filter(|t| b.contains(t)).collect()),
            (a, b) => a.or(b),
        };
        self.description = self.description.or(other.description);
        self.format = self.format.or(other.format);
        self.default = self.default.or(other.default);
        self.deprecated |= other.deprecated;
        self
    }
    /// What holds where either may apply.
    fn or(self, other: Self) -> Self {
        let mut one = Self::unknown();
        one.types = self.types.or(other.types);
        // Only a branch that admits an object says anything about members.
        let objects = (
            self.types.has(Types::OBJECT),
            other.types.has(Types::OBJECT),
        );
        (one.members, one.required) = match objects {
            (true, false) => (self.members, self.required),
            (false, true) => (other.members, other.required),
            (false, false) => (vec![], vec![]),
            (true, true) => {
                let mut members = self.members;
                merge(&mut members, other.members, Node::any);
                let mut required = self.required;
                required.retain(|name| other.required.contains(name));
                (members, required)
            }
        };
        let arrays = (self.types.has(Types::ARRAY), other.types.has(Types::ARRAY));
        one.items = match arrays {
            (true, false) => self.items,
            (false, true) => other.items,
            _ => self.items.zip(other.items).map(|(a, b)| Node::any(a, b)),
        };
        one.tuple = self.tuple || other.tuple;
        one.choices = self.choices.zip(other.choices).map(|(mut a, b)| {
            for value in b {
                if !holds(&a, &value) {
                    a.push(value);
                }
            }
            a
        });
        // A branch that admits no text adds none.
        let texts = |types: Types, texts| match types.has(Types::STRING) {
            true => texts,
            false => Some(vec![]),
        };
        let both = texts(self.types, self.texts).zip(texts(other.types, other.texts));
        one.texts = both.map(|(mut a, b): (Vec<String>, Vec<_>)| {
            for text in b {
                if !a.contains(&text) {
                    a.push(text);
                }
            }
            a
        });
        one.format = self.format.filter(|f| other.format.as_ref() == Some(f));
        one.deprecated = self.deprecated && other.deprecated;
        one
    }
}
fn holds(list: &[JsonValue], value: &JsonValue) -> bool {
    list.iter().any(|v| v.semantic_eq(value) == Some(true))
}

#[cfg(test)]
thread_local! {
    /// Every step that this thread has taken, whatever limit it counts towards.
    pub(crate) static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads shapes in one operation's schema environment.
pub(crate) struct Reader(pub SchemaEnvironment);
impl Reader {
    pub fn root(&self) -> Node {
        Node::One(self.0.root())
    }
    /// `left` is what the caller may still spend on all the places it asks about. None once
    /// that is used up. A place that needs more than its own share is told as unknown.
    pub fn shape(&self, node: &Node, left: &mut usize) -> Option<Shape> {
        let share = WORK.min(*left);
        let mut work = share;
        let shape = self.node(node, &mut work, &mut vec![]);
        if shape.is_none() && work < share {
            // How much of the last step was missing is not known, so count the whole share.
            work = 0;
        }
        *left -= share - work;
        #[cfg(test)]
        STEPS.set(STEPS.get() + share - work);
        match shape {
            None if *left == 0 => None,
            None => Some(Shape {
                beyond: true,
                ..Shape::unknown()
            }),
            shape => shape,
        }
    }
    /// None once the work is used up.
    fn node(&self, node: &Node, work: &mut usize, on: &mut Vec<SchemaOrigin>) -> Option<Shape> {
        Some(match node {
            Node::One(schema) => self.schema(schema, work, on)?,
            Node::All(nodes) => self.join(nodes, Shape::and, work, on)?,
            Node::Any(nodes) => self.join(nodes, Shape::or, work, on)?,
        })
    }
    fn join(
        &self,
        nodes: &[Node],
        how: fn(Shape, Shape) -> Shape,
        work: &mut usize,
        on: &mut Vec<SchemaOrigin>,
    ) -> Option<Shape> {
        let mut joined: Option<Shape> = None;
        for node in nodes {
            let shape = self.node(node, work, on)?;
            joined = Some(match joined {
                Some(joined) => how(joined, shape),
                None => shape,
            });
        }
        joined
    }
    /// `on` holds the schemas this one is reached through at the same place.
    fn schema(
        &self,
        schema: &SchemaNode,
        work: &mut usize,
        on: &mut Vec<SchemaOrigin>,
    ) -> Option<Shape> {
        *work = work.checked_sub(1)?;
        let mut shape = Shape::unknown();
        let value = schema.value();
        if value.view().as_bool() == Some(false) {
            shape.types = Types::NONE;
        }
        // A schema that reaches itself without entering the value says nothing here.
        if value.kind() != JsonKind::Object || on.contains(schema.origin()) {
            return Some(shape);
        }
        let listed =
            ["properties", "required", "enum"].map(|k| value.get(k).and_then(JsonRef::len));
        *work = work.checked_sub(listed.into_iter().flatten().sum())?;
        if on.len() == DISTANCE {
            return None;
        }
        on.push(schema.origin().clone());
        self.keywords(schema, value.view(), &mut shape);
        if let Some(uri) = text(value.get("$ref"))
            && let Ok(target) = self.0.resolve(schema, &uri)
        {
            shape = shape.and(self.schema(&target.schema, work, on)?);
        }
        let branches = |keyword: &str| {
            let count = value.get(keyword).and_then(JsonRef::len).unwrap_or(0);
            (0..count)
                .map(|at| schema.subschema(&[keyword, &at.to_string()]).ok())
                .collect::<Vec<_>>()
        };
        for branch in branches("allOf").into_iter().flatten() {
            shape = shape.and(self.schema(&branch, work, on)?);
        }
        for keyword in ["anyOf", "oneOf"] {
            let mut either: Option<Shape> = None;
            for branch in branches(keyword) {
                let branch = match branch {
                    Some(branch) => self.schema(&branch, work, on)?,
                    None => Shape::unknown(),
                };
                either = Some(match either {
                    Some(other) => other.or(branch),
                    None => branch,
                });
            }
            if let Some(either) = either {
                shape = shape.and(either);
            }
        }
        on.pop();
        Some(shape)
    }
    /// The schema's own keywords, apart from the ones that apply other schemas to this place.
    fn keywords(&self, schema: &SchemaNode, value: JsonRef<'_>, shape: &mut Shape) {
        match value.get("type").map(|t| (t.kind(), t)) {
            Some((JsonKind::String, t)) => {
                shape.types = Types::named(&text(Some(t)).unwrap_or_default())
            }
            Some((JsonKind::Array, t)) => {
                shape.types = t
                    .elements()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| text(Some(t)))
                    .fold(Types::NONE, |all, t| all.or(Types::named(&t)));
            }
            _ => {}
        }
        let choices = match value.get("const") {
            Some(only) => Some(vec![only.to_owned()]),
            None => value
                .get("enum")
                .and_then(JsonRef::elements)
                .map(|all| all.map(JsonRef::to_owned).collect()),
        };
        if let Some(choices) = &choices {
            let types = choices
                .iter()
                .fold(Types::NONE, |all, v| all.or(Types::of(v.view())));
            shape.types = shape.types.and(types);
            shape.texts = Some(
                choices
                    .iter()
                    .filter_map(|v| text(Some(v.view())))
                    .collect(),
            );
        }
        shape.choices = choices;
        for member in value
            .get("properties")
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
        {
            if let Some(name) = text(Some(member.name))
                && let Ok(node) = schema.subschema(&["properties", &name])
            {
                shape.members.push((name, Node::One(node)));
            }
        }
        shape.required = value
            .get("required")
            .and_then(JsonRef::elements)
            .into_iter()
            .flatten()
            .filter_map(|name| text(Some(name)))
            .collect();
        shape.items = schema.subschema(&["items"]).ok().map(Node::One);
        shape.tuple = value.get("prefixItems").is_some();
        shape.description = text(value.get("description"));
        shape.format = text(value.get("format"));
        shape.default = value.get("default").map(JsonRef::to_owned);
        shape.deprecated = value.get("deprecated").and_then(JsonRef::as_bool) == Some(true);
    }
}
fn text(value: Option<JsonRef<'_>>) -> Option<String> {
    value?.as_str().map(|text| text.into_owned())
}
