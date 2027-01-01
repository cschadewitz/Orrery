//! The document tree.
//!
//! A node is a handle: clones share the node, as references do in JavaScript. So a caller can hold
//! a map, change it, and find the change in the document.

use crate::error::Error;
use crate::parse::cst::{SrcItem, SrcToken};
use crate::schema::SchemaRef;
use crate::value::Value;
use std::cell::{Ref, RefCell, RefMut};
use std::fmt;
use std::rc::Rc;

/// Byte offsets of a node: its start, the end of its value, and the end of what follows on the line.
pub type Range = [usize; 3];

/// What every node can carry.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    /// A comment on or immediately after the node, without its `#`.
    pub comment: Option<String>,
    /// A comment before the node.
    pub comment_before: Option<String>,
    /// A blank line before the node and its comment.
    pub space_before: bool,
    /// The anchor's name. An alias has none.
    pub anchor: Option<String>,
    /// A full tag, when the source or the node's kind gave one.
    pub tag: Option<String>,
    pub range: Option<Range>,
    pub src_token: Option<SrcToken>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarType {
    BlockFolded,
    BlockLiteral,
    Plain,
    QuoteDouble,
    QuoteSingle,
}

/// How a number was written, when it was not plain decimal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bin,
    Exp,
    Hex,
    Oct,
    Time,
}

#[derive(Clone, Debug, Default)]
pub struct ScalarData {
    pub value: Value,
    pub style: Option<ScalarType>,
    /// The text the value was read from, after quotes and folding are taken off.
    pub source: Option<String>,
    pub format: Option<Format>,
    pub min_fraction_digits: Option<usize>,
    /// Set on a YAML 1.1 merge key.
    pub(crate) merges: bool,
    pub meta: Meta,
}

#[derive(Clone, Debug, Default)]
pub struct AliasData {
    /// The name of the anchor it stands for.
    pub source: String,
    pub meta: Meta,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapKind {
    #[default]
    Map,
    /// `!!set`
    Set,
}

#[derive(Clone, Debug, Default)]
pub struct MapData {
    pub items: Vec<Pair>,
    /// Written as `{ }`. `None` lets the writer choose, which matters for an empty map.
    pub flow: Option<bool>,
    pub kind: MapKind,
    pub meta: Meta,
    pub(crate) schema: Option<SchemaRef>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SeqKind {
    #[default]
    Seq,
    /// `!!omap`, whose items are pairs.
    OrderedMap,
}

#[derive(Clone, Debug, Default)]
pub struct SeqData {
    pub items: Vec<Node>,
    /// Written as `[ ]`.
    pub flow: Option<bool>,
    pub kind: SeqKind,
    pub meta: Meta,
    pub(crate) schema: Option<SchemaRef>,
}

macro_rules! handle {
    ($(#[$doc:meta])* $name:ident, $data:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(Rc<RefCell<$data>>);

        impl $name {
            pub fn new(data: $data) -> Self {
                Self(Rc::new(RefCell::new(data)))
            }

            pub fn borrow(&self) -> Ref<'_, $data> {
                self.0.borrow()
            }

            pub fn borrow_mut(&self) -> RefMut<'_, $data> {
                self.0.borrow_mut()
            }

            /// `a === b`
            pub fn is(&self, other: &Self) -> bool {
                Rc::ptr_eq(&self.0, &other.0)
            }

            pub(crate) fn id(&self) -> usize {
                Rc::as_ptr(&self.0).cast::<()>() as usize
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

handle!(
    /// A string, number, boolean, null or date.
    Scalar,
    ScalarData
);
handle!(
    /// `*name`
    Alias,
    AliasData
);
handle!(YamlMap, MapData);
handle!(YamlSeq, SeqData);

/// A key and its value. Either can be a value that is not a node yet; the writer makes one of it.
#[derive(Clone, Debug)]
pub struct Pair {
    pub key: Node,
    pub value: Node,
    /// The entry it was made from, kept when `keep_source_tokens` is set.
    pub src_token: Option<SrcItem>,
}

impl Pair {
    pub fn new(key: impl Into<Node>, value: impl Into<Node>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            src_token: None,
        }
    }

    /// The key's value: a scalar's, or a key that is not a node yet. `None` for a collection or alias.
    pub fn key_value(&self) -> Option<Value> {
        self.key.scalar_value()
    }

    /// Whether the key is this string or number.
    pub fn has_key(&self, key: &Key) -> bool {
        match &self.key {
            Node::Scalar(scalar) => key.equals(&scalar.borrow().value),
            Node::Raw(value) => key.equals(value),
            _ => false,
        }
    }
}

/// Any place in the tree.
#[derive(Clone, Debug)]
pub enum Node {
    Scalar(Scalar),
    Map(YamlMap),
    Seq(YamlSeq),
    Alias(Alias),
    /// An entry of an `!!omap` or `!!pairs` sequence.
    Pair(Box<Pair>),
    /// A value put into the tree as it is. It has no comments or style of its own.
    Raw(Value),
}

impl Node {
    pub const NULL: Self = Self::Raw(Value::Null);

    pub fn as_scalar(&self) -> Option<&Scalar> {
        match self {
            Self::Scalar(node) => Some(node),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&YamlMap> {
        match self {
            Self::Map(node) => Some(node),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> Option<&YamlSeq> {
        match self {
            Self::Seq(node) => Some(node),
            _ => None,
        }
    }

    pub fn as_alias(&self) -> Option<&Alias> {
        match self {
            Self::Alias(node) => Some(node),
            _ => None,
        }
    }

    /// `isNode`: not a pair, and not a value put in as it is.
    pub fn is_node(&self) -> bool {
        !matches!(self, Self::Pair(_) | Self::Raw(_))
    }

    pub fn is_collection(&self) -> bool {
        matches!(self, Self::Map(_) | Self::Seq(_))
    }

    /// `node == null`
    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Raw(value) if value.is_nullish())
    }

    /// `a === b`, for nodes.
    pub fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalar(a), Self::Scalar(b)) => a.is(b),
            (Self::Map(a), Self::Map(b)) => a.is(b),
            (Self::Seq(a), Self::Seq(b)) => a.is(b),
            (Self::Alias(a), Self::Alias(b)) => a.is(b),
            _ => false,
        }
    }

    pub(crate) fn id(&self) -> Option<usize> {
        match self {
            Self::Scalar(node) => Some(node.id()),
            Self::Map(node) => Some(node.id()),
            Self::Seq(node) => Some(node.id()),
            Self::Alias(node) => Some(node.id()),
            Self::Pair(_) | Self::Raw(_) => None,
        }
    }

    /// The value of a scalar, or of a value put in as it is; `None` for a collection or alias.
    pub fn scalar_value(&self) -> Option<Value> {
        match self {
            Self::Scalar(node) => Some(node.borrow().value.clone()),
            Self::Raw(value) => Some(value.clone()),
            _ => None,
        }
    }

    /// The string a scalar holds.
    pub fn as_string(&self) -> Option<String> {
        match self.scalar_value() {
            Some(Value::String(s)) => Some(s),
            _ => None,
        }
    }

    pub fn meta(&self) -> Option<Ref<'_, Meta>> {
        match self {
            Self::Scalar(node) => Some(Ref::map(node.borrow(), |data| &data.meta)),
            Self::Map(node) => Some(Ref::map(node.borrow(), |data| &data.meta)),
            Self::Seq(node) => Some(Ref::map(node.borrow(), |data| &data.meta)),
            Self::Alias(node) => Some(Ref::map(node.borrow(), |data| &data.meta)),
            Self::Pair(_) | Self::Raw(_) => None,
        }
    }

    pub fn meta_mut(&self) -> Option<RefMut<'_, Meta>> {
        match self {
            Self::Scalar(node) => Some(RefMut::map(node.borrow_mut(), |data| &mut data.meta)),
            Self::Map(node) => Some(RefMut::map(node.borrow_mut(), |data| &mut data.meta)),
            Self::Seq(node) => Some(RefMut::map(node.borrow_mut(), |data| &mut data.meta)),
            Self::Alias(node) => Some(RefMut::map(node.borrow_mut(), |data| &mut data.meta)),
            Self::Pair(_) | Self::Raw(_) => None,
        }
    }

    /// The anchor on a scalar or collection.
    pub fn anchor(&self) -> Option<String> {
        self.meta()
            .and_then(|meta| meta.anchor.clone())
            .filter(|anchor| !anchor.is_empty())
    }

    pub fn range(&self) -> Option<Range> {
        self.meta().and_then(|meta| meta.range)
    }

    /// A collection's own `setIn`; `rest` is what is left of the path below this node.
    fn set_below(&self, rest: &[Key], value: Node) -> Option<Result<(), Error>> {
        match self {
            Self::Map(node) => Some(node.set_in(rest, value)),
            Self::Seq(node) => Some(node.set_in(rest, value)),
            _ => None,
        }
    }

    fn delete_below(&self, rest: &[Key]) -> Option<Result<bool, Error>> {
        match self {
            Self::Map(node) => Some(node.delete_in(rest)),
            Self::Seq(node) => Some(node.delete_in(rest)),
            _ => None,
        }
    }

    pub(crate) fn get_below(&self, path: &[Key]) -> Option<Node> {
        match self {
            Self::Map(node) => node.get_in(path),
            Self::Seq(node) => node.get_in(path),
            _ => None,
        }
    }
}

impl From<Scalar> for Node {
    fn from(node: Scalar) -> Self {
        Self::Scalar(node)
    }
}

impl From<YamlMap> for Node {
    fn from(node: YamlMap) -> Self {
        Self::Map(node)
    }
}

impl From<YamlSeq> for Node {
    fn from(node: YamlSeq) -> Self {
        Self::Seq(node)
    }
}

impl From<Alias> for Node {
    fn from(node: Alias) -> Self {
        Self::Alias(node)
    }
}

impl<T: Into<Value>> From<T> for Node {
    fn from(value: T) -> Self {
        Self::Raw(value.into())
    }
}

/// One step of a path: a map key or a sequence index.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    String(String),
    Number(f64),
}

impl Key {
    fn equals(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::String(a), Value::String(b)) => a == b,
            (Self::Number(a), Value::Number(b)) => a == b,
            _ => false,
        }
    }

    /// The place in a sequence this key names: a whole number, as a number or as text.
    fn as_index(&self) -> Option<usize> {
        let n = match self {
            Self::Number(n) => *n,
            Self::String(s) if s.is_empty() => return None,
            Self::String(s) => orrery_js::number::from_string(s),
        };
        (n >= 0.0 && n.fract() == 0.0 && n.is_finite()).then_some(n as usize)
    }

    /// A number that makes a new sequence rather than a map.
    pub(crate) fn as_new_index(&self) -> Option<usize> {
        match self {
            Self::Number(_) => self.as_index(),
            Self::String(_) => None,
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(s) => f.write_str(s),
            Self::Number(n) => f.write_str(&orrery_js::number::to_string(*n)),
        }
    }
}

impl From<Key> for Value {
    fn from(key: Key) -> Self {
        match key {
            Key::String(s) => Self::String(s),
            Key::Number(n) => Self::Number(n),
        }
    }
}

impl From<&Key> for Value {
    fn from(key: &Key) -> Self {
        key.clone().into()
    }
}

impl From<&Key> for Key {
    fn from(key: &Key) -> Self {
        key.clone()
    }
}

impl From<&str> for Key {
    fn from(key: &str) -> Self {
        Self::String(key.to_owned())
    }
}

impl From<String> for Key {
    fn from(key: String) -> Self {
        Self::String(key)
    }
}

impl From<&String> for Key {
    fn from(key: &String) -> Self {
        Self::String(key.clone())
    }
}

impl From<usize> for Key {
    fn from(key: usize) -> Self {
        Self::Number(key as f64)
    }
}

impl From<f64> for Key {
    fn from(key: f64) -> Self {
        Self::Number(key)
    }
}

/// A path from mixed parts: `path!["nodes", id, "type"]`.
#[macro_export]
macro_rules! path {
    ($($part:expr),* $(,)?) => {
        [$($crate::Key::from($part)),*]
    };
}

/// `isScalarValue`: what can replace the value inside a scalar node, keeping its comments and style.
fn is_scalar_value(node: &Node) -> bool {
    matches!(node, Node::Raw(value) if !value.is_object_like())
}

fn no_collection_at(key: &Key, rest: &[Key]) -> Error {
    let rest: Vec<String> = rest.iter().map(ToString::to_string).collect();
    Error::General(format!(
        "Expected YAML collection at {key}. Remaining path: {}",
        rest.join(",")
    ))
}

/// `pair.value = value`, keeping a scalar's node and its comments and anchors.
fn assign(slot: &mut Node, value: Node) {
    if let Node::Scalar(previous) = slot
        && is_scalar_value(&value)
    {
        if let Node::Raw(value) = value {
            previous.borrow_mut().value = value;
        }
        return;
    }
    *slot = value;
}

/// A pair's value is never undefined.
fn defined(value: Node) -> Node {
    if matches!(value, Node::Raw(Value::Undefined)) {
        Node::NULL
    } else {
        value
    }
}

macro_rules! collection_paths {
    ($name:ident) => {
        impl $name {
            /// The node at `path`, or `None`. An empty path has none.
            pub fn get_in(&self, path: &[Key]) -> Option<Node> {
                let (key, rest) = path.split_first()?;
                let node = self.get(key)?;
                if rest.is_empty() {
                    Some(node)
                } else {
                    node.get_below(rest)
                }
            }

            /// Set the value at `path`, making the collections that are missing on the way.
            pub fn set_in(&self, path: &[Key], value: impl Into<Node>) -> Result<(), Error> {
                let Some((key, rest)) = path.split_first() else {
                    return Ok(());
                };
                let value = value.into();
                if rest.is_empty() {
                    return self.set(key, value);
                }
                let Some(node) = self.get(key) else {
                    let schema = self.borrow().schema.clone();
                    let Some(schema) = schema else {
                        return Err(no_collection_at(key, rest));
                    };
                    return self.set(key, schema.collection_from_path(rest, value)?);
                };
                node.set_below(rest, value)
                    .unwrap_or_else(|| Err(no_collection_at(key, rest)))
            }

            /// Remove the entry at `path`. `false` when it was not there.
            pub fn delete_in(&self, path: &[Key]) -> Result<bool, Error> {
                let Some((key, rest)) = path.split_first() else {
                    return Ok(false);
                };
                if rest.is_empty() {
                    return Ok(self.delete(key));
                }
                self.get(key)
                    .and_then(|node| node.delete_below(rest))
                    .unwrap_or_else(|| Err(no_collection_at(key, rest)))
            }
        }
    };
}

collection_paths!(YamlMap);
collection_paths!(YamlSeq);

impl YamlMap {
    /// `hasAllNullValues`: no pair has a value. With `allow_scalar`, a bare null node counts as none.
    pub(crate) fn has_all_null_values(&self, allow_scalar: bool) -> bool {
        self.borrow().items.iter().all(|pair| match &pair.value {
            Node::Raw(value) => value.is_nullish(),
            Node::Scalar(scalar) if allow_scalar => {
                let scalar = scalar.borrow();
                scalar.value.is_nullish()
                    && scalar.meta.comment_before.is_none()
                    && scalar.meta.comment.is_none()
                    && scalar.meta.tag.is_none()
            }
            _ => false,
        })
    }

    fn position(&self, key: &Key) -> Option<usize> {
        self.borrow().items.iter().position(|pair| pair.has_key(key))
    }

    pub fn has(&self, key: impl Into<Key>) -> bool {
        self.position(&key.into()).is_some()
    }

    /// The node at `key`; `None` when there is none or it is null and not a node. A `!!set` gives the
    /// pair, as its keys have no values.
    pub fn get(&self, key: impl Into<Key>) -> Option<Node> {
        let at = self.position(&key.into())?;
        let data = self.borrow();
        let pair = &data.items[at];
        if data.kind == MapKind::Set {
            return Some(Node::Pair(Box::new(pair.clone())));
        }
        (!pair.value.is_nullish()).then(|| pair.value.clone())
    }

    /// Set the value at `key`. A scalar already there keeps its node, so its comments and style too.
    /// For a `!!set` the value is a boolean that adds or removes the key.
    pub fn set(&self, key: impl Into<Key>, value: impl Into<Node>) -> Result<(), Error> {
        let (key, value) = (key.into(), value.into());
        let at = self.position(&key);
        let mut data = self.borrow_mut();
        if data.kind == MapKind::Set {
            let Node::Raw(Value::Bool(value)) = value else {
                let found = if let Node::Raw(value) = &value {
                    value.type_of()
                } else {
                    "object"
                };
                return Err(Error::General(format!(
                    "Expected boolean value for set(key, value) in a YAML set, not {found}"
                )));
            };
            match at {
                Some(at) if !value => drop(data.items.remove(at)),
                None if value => data.items.push(Pair::new(Value::from(key), Node::NULL)),
                _ => {}
            }
            return Ok(());
        }
        match at {
            Some(at) => assign(&mut data.items[at].value, defined(value)),
            None => data.items.push(Pair::new(Value::from(key), defined(value))),
        }
        Ok(())
    }

    /// Remove the entry at `key`. `false` when it was not there.
    pub fn delete(&self, key: impl Into<Key>) -> bool {
        let at = self.position(&key.into());
        if let Some(at) = at {
            self.borrow_mut().items.remove(at);
        }
        at.is_some()
    }
}

impl YamlSeq {
    fn pair_of(item: &Node) -> Option<&Pair> {
        match item {
            Node::Pair(pair) => Some(pair),
            _ => None,
        }
    }

    /// Where `key` is: a place in the sequence, or for an `!!omap` the pair with that key.
    fn position(&self, key: &Key) -> Option<usize> {
        let data = self.borrow();
        match data.kind {
            SeqKind::Seq => key.as_index(),
            SeqKind::OrderedMap => data
                .items
                .iter()
                .position(|item| Self::pair_of(item).is_some_and(|pair| pair.has_key(key))),
        }
    }

    pub fn len(&self) -> usize {
        self.borrow().items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has(&self, key: impl Into<Key>) -> bool {
        self.position(&key.into()).is_some_and(|at| at < self.len())
    }

    pub fn get(&self, key: impl Into<Key>) -> Option<Node> {
        let at = self.position(&key.into())?;
        match self.borrow().items.get(at)? {
            Node::Pair(pair) if self.borrow().kind == SeqKind::OrderedMap => {
                (!pair.value.is_nullish()).then(|| pair.value.clone())
            }
            Node::Raw(Value::Undefined) => None,
            node => Some(node.clone()),
        }
    }

    pub fn set(&self, key: impl Into<Key>, value: impl Into<Node>) -> Result<(), Error> {
        let (key, value) = (key.into(), value.into());
        let at = self.position(&key);
        let mut data = self.borrow_mut();
        if data.kind == SeqKind::OrderedMap {
            match at.and_then(|at| data.items.get_mut(at)) {
                Some(Node::Pair(pair)) => assign(&mut pair.value, defined(value)),
                _ => data
                    .items
                    .push(Node::Pair(Box::new(Pair::new(Value::from(key), defined(value))))),
            }
            return Ok(());
        }
        let Some(at) = at else {
            return Err(Error::General(format!("Expected a valid index, not {key}.")));
        };
        if at >= data.items.len() {
            check_length(at)?;
            data.items.resize(at + 1, Node::Raw(Value::Undefined));
        }
        assign(&mut data.items[at], value);
        Ok(())
    }

    pub fn delete(&self, key: impl Into<Key>) -> bool {
        let at = self.position(&key.into()).filter(|at| *at < self.len());
        if let Some(at) = at {
            self.borrow_mut().items.remove(at);
        }
        at.is_some()
    }
}

/// JavaScript keeps an array with one far entry sparse, and then runs out of time or memory writing
/// it. Refuse it at once.
pub(crate) fn check_length(at: usize) -> Result<(), Error> {
    if at < 1_000_000 {
        Ok(())
    } else {
        Err(Error::Range("Invalid array length".to_owned()))
    }
}
