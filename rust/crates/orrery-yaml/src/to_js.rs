//! Turns the tree into JavaScript values: aliases are followed and `<<` keys merged
//! (`nodes/toJS.js`, `nodes/Alias.js`, `nodes/addPairToJSMap.js`, `schema/yaml-1.1/merge.js`).

use crate::document::Document;
use crate::error::{Error, MAX_DEPTH, with_stack};
use crate::nodes::{Alias, MapKind, Node, Pair, ScalarType, SeqKind, YamlMap, YamlSeq};
use crate::stringify::stringify_key;
use crate::value::{Object, Value};
use crate::visit::visit;
use std::collections::HashMap;

const MAX_ALIAS_COUNT: usize = 100;

enum Resolved {
    /// The value is being made.
    Pending,
    /// A collection that is being filled. An alias to it would hold itself.
    Open,
    Done(Value),
}

struct Anchor {
    name: String,
    alias_count: usize,
    count: usize,
    res: Resolved,
}

/// What each alias stands for: the last node with its anchor before it.
#[derive(Default)]
struct Targets {
    of: HashMap<usize, Option<Node>>,
    /// The last node of each name in the whole document, for an alias that is not in it.
    last: HashMap<String, Node>,
}

struct Ctx<'a> {
    doc: &'a Document,
    anchors: HashMap<usize, Anchor>,
    targets: Option<Targets>,
    depth: usize,
    /// An alias was found inside the node it stands for.
    circular: bool,
}

/// The object a pair is added to.
enum Target {
    Object(Object),
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
}

impl Target {
    fn into_value(self) -> Value {
        match self {
            Self::Object(object) => Value::Object(object),
            Self::Map(entries) => Value::Map(entries),
            Self::Set(items) => Value::Set(items),
        }
    }

    /// Add an entry that came from a merge, unless its key is there.
    fn merge(&mut self, key: Value, value: Value) {
        match self {
            Self::Map(entries) => {
                if !entries.iter().any(|(other, _)| other.same_value_zero(&key)) {
                    entries.push((key, value));
                }
            }
            Self::Set(items) => add_to_set(items, key),
            Self::Object(object) => {
                let key = key.to_js_string();
                if !object.contains_key(&key) {
                    object.insert(key, value);
                }
            }
        }
    }
}

fn add_to_set(items: &mut Vec<Value>, item: Value) {
    if !items.iter().any(|other| other.same_value_zero(&item)) {
        items.push(item);
    }
}

fn set_in_map(entries: &mut Vec<(Value, Value)>, key: Value, value: Value) {
    match entries.iter_mut().find(|(other, _)| other.same_value_zero(&key)) {
        Some((_, slot)) => *slot = value,
        None => entries.push((key, value)),
    }
}

pub(crate) fn to_js(doc: &Document, node: &Node) -> Result<Value, Error> {
    let mut ctx = Ctx {
        doc,
        anchors: HashMap::new(),
        targets: None,
        depth: 0,
        circular: false,
    };
    let value = ctx.node(node)?;
    if ctx.circular && holds_circle(&value) {
        // JavaScript makes an object that holds itself. No caller can use one, and Rust has none.
        return Err(Error::General("Converting circular structure to JSON".to_owned()));
    }
    Ok(value)
}

/// Stands for an object that is still being made. As a map's key it becomes text, and an entry with
/// it can be replaced, so whether it stays is only known at the end.
const CIRCLE: &str = "\0circular\0";

fn holds_circle(value: &Value) -> bool {
    with_stack(|| match value {
        Value::Array(items) | Value::Set(items) => items.iter().any(holds_circle),
        Value::Map(entries) => entries
            .iter()
            .any(|(key, value)| holds_circle(key) || holds_circle(value)),
        Value::Object(object) => object.contains_key(CIRCLE) || object.iter().any(|(_, value)| holds_circle(value)),
        _ => false,
    })
}

/// `toJS` of a value that is not a node: only a date or bytes have a `toJSON` of their own.
fn raw_to_js(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(raw_to_js).collect()),
        Value::Date(_) | Value::Bytes(_) => value.to_json().map_or(Value::Undefined, Value::from),
        value => value.clone(),
    }
}

impl Ctx<'_> {
    fn node(&mut self, node: &Node) -> Result<Value, Error> {
        let anchor = if matches!(node, Node::Alias(_)) {
            None
        } else {
            node.anchor()
        };
        let (Some(name), Some(id)) = (anchor, node.id()) else {
            return self.convert(node);
        };
        self.anchors.insert(
            id,
            Anchor {
                name,
                alias_count: 0,
                count: 1,
                res: Resolved::Pending,
            },
        );
        if node.is_collection()
            && let Some(anchor) = self.anchors.get_mut(&id)
        {
            anchor.res = Resolved::Open;
        }
        let value = self.convert(node)?;
        if let Some(anchor) = self.anchors.get_mut(&id) {
            anchor.res = Resolved::Done(value.clone());
        }
        Ok(value)
    }

    fn convert(&mut self, node: &Node) -> Result<Value, Error> {
        match node {
            Node::Scalar(scalar) => Ok(scalar.borrow().value.clone()),
            Node::Raw(value) => Ok(raw_to_js(value)),
            Node::Alias(alias) => self.alias(alias),
            Node::Pair(pair) => {
                let mut target = Target::Object(Object::new());
                self.add_pair(&mut target, pair)?;
                Ok(target.into_value())
            }
            Node::Map(map) => {
                let target = match map.borrow().kind {
                    MapKind::Map => Target::Object(Object::new()),
                    MapKind::Set => Target::Set(Vec::new()),
                };
                self.map(map, target).map(Target::into_value)
            }
            Node::Seq(seq) => self.nested(|ctx| ctx.seq(seq)),
        }
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        // An alias can put a deep tree inside another one, so this can pass the parser's limit.
        if self.depth > 2 * MAX_DEPTH {
            return Err(Error::too_deep());
        }
        self.depth += 1;
        let res = with_stack(|| f(self));
        self.depth -= 1;
        res
    }

    fn map(&mut self, map: &YamlMap, mut target: Target) -> Result<Target, Error> {
        self.nested(|ctx| {
            for pair in &map.borrow().items {
                ctx.add_pair(&mut target, pair)?;
            }
            Ok(target)
        })
    }

    fn seq(&mut self, seq: &YamlSeq) -> Result<Value, Error> {
        let seq = seq.borrow();
        if seq.kind == SeqKind::Seq {
            return Ok(Value::Array(
                seq.items.iter().map(|item| self.node(item)).collect::<Result<_, _>>()?,
            ));
        }
        let mut entries: Vec<(Value, Value)> = Vec::new();
        for item in &seq.items {
            let (key, value) = match item {
                Node::Pair(pair) => (self.node(&pair.key)?, self.node(&pair.value)?),
                item => (self.node(item)?, Value::Undefined),
            };
            if entries.iter().any(|(other, _)| other.same_value_zero(&key)) {
                return Err(Error::General(
                    "Ordered maps must not include duplicate keys".to_owned(),
                ));
            }
            entries.push((key, value));
        }
        Ok(Value::Map(entries))
    }

    fn add_pair(&mut self, target: &mut Target, pair: &Pair) -> Result<(), Error> {
        if self.is_merge(&pair.key) {
            return self.merge(target, &pair.value);
        }
        let key = self.node(&pair.key)?;
        match target {
            Target::Map(entries) => {
                let value = self.node(&pair.value)?;
                set_in_map(entries, key, value);
            }
            Target::Set(items) => add_to_set(items, key),
            Target::Object(object) => {
                let key = self.string_key(&pair.key, key)?;
                let value = self.node(&pair.value)?;
                object.insert(key, value);
            }
        }
        Ok(())
    }

    fn string_key(&mut self, node: &Node, key: Value) -> Result<String, Error> {
        match key {
            Value::Null => Ok(String::new()),
            key if !key.is_object_like() => Ok(key.to_js_string()),
            key => match node {
                Node::Raw(_) | Node::Pair(_) => Ok(key
                    .to_json()
                    .map(|json| orrery_js::json::stringify(&json))
                    .unwrap_or_default()),
                Node::Scalar(_) => Ok(key.to_js_string()),
                node => stringify_key(self.doc, node, self.anchors.values().map(|anchor| anchor.name.clone())),
            },
        }
    }

    fn is_merge(&self, key: &Node) -> bool {
        let is_merge_value = |value: &Value| matches!(value, Value::MergeKey) || value.as_str() == Some("<<");
        match key {
            Node::Scalar(scalar) => {
                let scalar = scalar.borrow();
                scalar.merges
                    || (scalar.style.is_none_or(|style| style == ScalarType::Plain)
                        && is_merge_value(&scalar.value)
                        && self.doc.schema.merges_by_default())
            }
            Node::Raw(value) => is_merge_value(value) && self.doc.schema.merges_by_default(),
            _ => false,
        }
    }

    // If the value associated with a merge key is a single mapping node, each of
    // its key/value pairs is inserted into the current mapping, unless the key
    // already exists in it. If the value associated with the merge key is a
    // sequence, then this sequence is expected to contain mapping nodes and each
    // of these nodes is merged in turn according to its order in the sequence.
    // Keys in mapping nodes earlier in the sequence override keys specified in
    // later mapping nodes. -- http://yaml.org/type/merge.html
    fn merge(&mut self, target: &mut Target, value: &Node) -> Result<(), Error> {
        match self.follow(value)? {
            Some(Node::Seq(seq)) => {
                for item in &seq.borrow().items {
                    let source = self.follow(item)?;
                    self.merge_value(target, source)?;
                }
                Ok(())
            }
            source => {
                // `mergeValue` resolves again what is no alias any more.
                self.merge_value(target, source)
            }
        }
    }

    fn merge_value(&mut self, target: &mut Target, source: Option<Node>) -> Result<(), Error> {
        let Some(Node::Map(map)) = source else {
            return Err(Error::General("Merge sources must be maps or map aliases".to_owned()));
        };
        let entries = match map.borrow().kind {
            MapKind::Map => Target::Map(Vec::new()),
            MapKind::Set => Target::Set(Vec::new()),
        };
        match self.map(&map, entries)? {
            Target::Map(entries) => {
                for (key, value) in entries {
                    target.merge(key, value);
                }
            }
            Target::Set(items) => {
                // The package takes each item of a set apart as if it were a `[key, value]`.
                for item in items {
                    let mut parts = match item {
                        Value::String(text) => text
                            .chars()
                            .map(|c| Value::from(c.to_string()))
                            .collect::<Vec<_>>()
                            .into_iter(),
                        Value::Array(items) => items.into_iter(),
                        item => {
                            return Err(Error::Type(format!(
                                "{} {} is not iterable",
                                item.type_of(),
                                item.to_js_string()
                            )));
                        }
                    };
                    let key = parts.next().unwrap_or(Value::Undefined);
                    target.merge(key, parts.next().unwrap_or(Value::Undefined));
                }
            }
            Target::Object(_) => {}
        }
        Ok(())
    }

    /// `resolveAliasValue`
    fn follow(&mut self, node: &Node) -> Result<Option<Node>, Error> {
        match node {
            Node::Alias(alias) => self.resolve(alias),
            node => Ok(Some(node.clone())),
        }
    }

    fn target(&mut self, alias: &Alias) -> Option<Node> {
        let doc = self.doc;
        let targets = self.targets.get_or_insert_with(|| {
            let mut targets = Targets::default();
            visit(&doc.contents, &mut |node| {
                if let Node::Alias(alias) = node {
                    let found = targets.last.get(&alias.borrow().source).cloned();
                    targets.of.entry(alias.id()).or_insert(found);
                } else if let Some(name) = node.anchor() {
                    targets.last.insert(name, node.clone());
                }
            });
            targets
        });
        match targets.of.get(&alias.id()) {
            Some(target) => target.clone(),
            None => targets.last.get(&alias.borrow().source).cloned(),
        }
    }

    /// The node an alias stands for. Counts how often it is used: a small text can otherwise ask
    /// for more memory than there is.
    fn resolve(&mut self, alias: &Alias) -> Result<Option<Node>, Error> {
        let Some(found) = self.target(alias) else {
            return Ok(None);
        };
        let Some(id) = found.id() else { return Ok(None) };
        if !self.anchors.contains_key(&id) {
            // Resolve anchors for Node.prototype.toJS()
            self.node(&found)?;
        }
        match self.anchors.get_mut(&id) {
            Some(anchor) if !matches!(anchor.res, Resolved::Pending) => anchor.count += 1,
            _ => {
                let message = "This should not happen: Alias anchor was not resolved?";
                return Err(Error::Reference(message.to_owned()));
            }
        }
        if self.anchors.get(&id).is_some_and(|anchor| anchor.alias_count == 0) {
            let alias_count = self.alias_count(&found);
            if let Some(anchor) = self.anchors.get_mut(&id) {
                anchor.alias_count = alias_count;
            }
        }
        if self
            .anchors
            .get(&id)
            .is_some_and(|anchor| anchor.count.saturating_mul(anchor.alias_count) > MAX_ALIAS_COUNT)
        {
            let message = "Excessive alias count indicates a resource exhaustion attack";
            return Err(Error::Reference(message.to_owned()));
        }
        Ok(Some(found))
    }

    /// The largest count of aliases on one way into a node.
    fn alias_count(&mut self, node: &Node) -> usize {
        with_stack(|| match node {
            Node::Alias(alias) => {
                let id = self.target(alias).and_then(|source| source.id());
                id.and_then(|id| self.anchors.get(&id))
                    .map_or(0, |anchor| anchor.count.saturating_mul(anchor.alias_count))
            }
            Node::Map(map) => {
                let map = map.borrow();
                map.items
                    .iter()
                    .map(|pair| self.pair_alias_count(pair))
                    .max()
                    .unwrap_or(0)
            }
            Node::Seq(seq) => {
                let seq = seq.borrow();
                seq.items.iter().map(|item| self.alias_count(item)).max().unwrap_or(0)
            }
            Node::Pair(pair) => self.pair_alias_count(pair),
            Node::Scalar(_) | Node::Raw(_) => 1,
        })
    }

    fn pair_alias_count(&mut self, pair: &Pair) -> usize {
        self.alias_count(&pair.key).max(self.alias_count(&pair.value))
    }

    fn alias(&mut self, alias: &Alias) -> Result<Value, Error> {
        let Some(source) = self.resolve(alias)? else {
            return Err(Error::Reference(format!(
                "Unresolved alias (the anchor must be set before the alias): {}",
                alias.borrow().source
            )));
        };
        match source
            .id()
            .and_then(|id| self.anchors.get(&id))
            .map(|anchor| &anchor.res)
        {
            Some(Resolved::Done(value)) => Ok(value.clone()),
            _ => {
                self.circular = true;
                Ok(Value::Object([(CIRCLE, Value::Null)].into_iter().collect()))
            }
        }
    }
}
